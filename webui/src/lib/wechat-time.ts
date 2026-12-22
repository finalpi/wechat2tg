import {isEnglish} from './i18n'

const WEEKDAYS_ZH = ['周日', '周一', '周二', '周三', '周四', '周五', '周六']
const WEEKDAYS_EN = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']
const MONTHS_EN = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

function startOfDay(date: Date) {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime()
}

function pad2(n: number) {
  return String(n).padStart(2, '0')
}

export function formatClock(timestamp: number): string {
  const date = new Date(timestamp * 1000)
  return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`
}

/** WeChat-style compact time for conversation list items. */
export function formatConversationTime(timestamp: number, nowMs = Date.now()): string {
  if (!timestamp || timestamp <= 0) return ''
  const en = isEnglish()
  const date = new Date(timestamp * 1000)
  const now = new Date(nowMs)
  const dayDiff = Math.round((startOfDay(now) - startOfDay(date)) / 86_400_000)
  if (dayDiff === 0) return formatClock(timestamp)
  if (dayDiff === 1) return en ? 'Yesterday' : '昨天'
  if (dayDiff > 1 && dayDiff < 7) return (en ? WEEKDAYS_EN : WEEKDAYS_ZH)[date.getDay()]
  if (date.getFullYear() === now.getFullYear()) return `${date.getMonth() + 1}/${date.getDate()}`
  return `${String(date.getFullYear()).slice(-2)}/${date.getMonth() + 1}/${date.getDate()}`
}

/** WeChat-style centered timeline divider label between message clusters. */
export function formatMessageDividerTime(timestamp: number, nowMs = Date.now()): string {
  if (!timestamp || timestamp <= 0) return ''
  const en = isEnglish()
  const date = new Date(timestamp * 1000)
  const now = new Date(nowMs)
  const clock = formatClock(timestamp)
  const dayDiff = Math.round((startOfDay(now) - startOfDay(date)) / 86_400_000)
  if (dayDiff === 0) return clock
  if (dayDiff === 1) return en ? `Yesterday ${clock}` : `昨天 ${clock}`
  if (dayDiff > 1 && dayDiff < 7) return `${(en ? WEEKDAYS_EN : WEEKDAYS_ZH)[date.getDay()]} ${clock}`
  if (date.getFullYear() === now.getFullYear()) {
    return en
      ? `${MONTHS_EN[date.getMonth()]} ${date.getDate()}, ${clock}`
      : `${date.getMonth() + 1}月${date.getDate()}日 ${clock}`
  }
  return en
    ? `${MONTHS_EN[date.getMonth()]} ${date.getDate()}, ${date.getFullYear()} ${clock}`
    : `${date.getFullYear()}年${date.getMonth() + 1}月${date.getDate()}日 ${clock}`
}

/** WeChat inserts a centered time pill on day change or when gap >= 5 minutes. */
export function shouldShowTimeDivider(previousTimestamp: number | undefined, currentTimestamp: number, gapSeconds = 300): boolean {
  if (previousTimestamp === undefined) return true
  const prevDate = new Date(previousTimestamp * 1000)
  const currDate = new Date(currentTimestamp * 1000)
  if (prevDate.getFullYear() !== currDate.getFullYear()
    || prevDate.getMonth() !== currDate.getMonth()
    || prevDate.getDate() !== currDate.getDate()) {
    return true
  }
  return currentTimestamp - previousTimestamp >= gapSeconds
}
