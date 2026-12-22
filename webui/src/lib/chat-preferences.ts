import {useEffect, useState} from 'react'
import {tr} from './i18n'
import type {Contact, ContactCategory} from './messages-api'

export const directoryCategories: {id:ContactCategory; label:string; enLabel:string}[] = [
  {id:'group',label:'群聊',enLabel:'Groups'},
  {id:'official',label:'公众号',enLabel:'Official Accounts'},
  {id:'service',label:'服务号',enLabel:'Service Accounts'},
  {id:'enterprise',label:'企业微信联系人',enLabel:'WeCom Contacts'},
  {id:'person',label:'联系人',enLabel:'Contacts'},
  {id:'unknown',label:'待识别',enLabel:'Unclassified'},
]
export function categoryLabel(id: ContactCategory): string {
  const found = directoryCategories.find(c => c.id === id)
  return found ? tr(found.label, found.enLabel) : id
}
export interface ChatPreferences {
  hiddenCategories: ContactCategory[]
  foldOfficialAccounts: boolean
}
export const DEFAULT_CHAT_PREFERENCES: ChatPreferences = {
  hiddenCategories: [],
  foldOfficialAccounts: true,
}
export const CHAT_PREFERENCES_KEY = 'webui-chat-preferences-v1'
export function parseChatPreferences(raw:string|null):ChatPreferences {
  try {
    const value = JSON.parse(raw || '{}')
    return {
      hiddenCategories: directoryCategories.map(c=>c.id).filter(id=>Array.isArray(value?.hiddenCategories) && value.hiddenCategories.includes(id)),
      foldOfficialAccounts: typeof value?.foldOfficialAccounts === 'boolean' ? value.foldOfficialAccounts : true,
    }
  } catch {return {...DEFAULT_CHAT_PREFERENCES}}
}
export function isOfficialOrServiceContact(contact: Pick<Contact, 'wxId' | 'category'>): boolean {
  return contact.category === 'official'
    || contact.category === 'service'
    || contact.wxId.startsWith('gh_')
}
export function isContactVisible(contact:Contact, preferences:ChatPreferences) {
  const category = contact.wxId === 'filehelper' && (!contact.category || contact.category === 'unknown')
    ? 'person'
    : (contact.category || (contact.kind === 'group' ? 'group' : 'unknown'))
  return !preferences.hiddenCategories.includes(category)
}
export function useChatPreferences() {
  const [preferences,setPreferences] = useState<ChatPreferences>(()=>{
    try {return parseChatPreferences(localStorage.getItem(CHAT_PREFERENCES_KEY))} catch {return {...DEFAULT_CHAT_PREFERENCES}}
  })
  const [error,setError] = useState('')
  useEffect(()=>{
    const changed = (event:StorageEvent)=>{if(event.key === CHAT_PREFERENCES_KEY || event.key === null)setPreferences(parseChatPreferences(event.newValue))}
    window.addEventListener('storage',changed)
    return ()=>window.removeEventListener('storage',changed)
  },[])
  const update = (next:ChatPreferences)=>{
    setPreferences(next)
    try {localStorage.setItem(CHAT_PREFERENCES_KEY,JSON.stringify(next));setError('')}
    catch {setError(tr('浏览器无法保存偏好，本次修改仅在当前页面生效。', 'Unable to save preferences in browser storage; changes apply only to this session.'))}
  }
  return {preferences,update,error}
}
