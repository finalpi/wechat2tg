import {createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode} from 'react'

export type Locale = 'zh-CN' | 'en-US'

export const LOCALE_KEY = 'webui-locale'

function readInitialLocale(): Locale {
  try {
    const saved = localStorage.getItem(LOCALE_KEY)
    if (saved === 'zh-CN' || saved === 'en-US') return saved
  } catch { /* ignore storage errors */ }
  if (typeof navigator !== 'undefined') {
    const lang = (navigator.language || '').toLowerCase()
    if (lang && !lang.startsWith('zh')) return 'en-US'
  }
  return 'zh-CN'
}

let currentLocale: Locale = readInitialLocale()
const listeners = new Set<() => void>()

function applyDocumentLang(locale: Locale) {
  if (typeof document !== 'undefined') {
    document.documentElement.lang = locale
  }
}

applyDocumentLang(currentLocale)

export function getLocale(): Locale {
  return currentLocale
}

export function isEnglish(): boolean {
  return currentLocale === 'en-US'
}

export function setAppLocale(next: Locale) {
  if (next !== 'zh-CN' && next !== 'en-US') return
  if (currentLocale === next) return
  currentLocale = next
  applyDocumentLang(next)
  try {
    localStorage.setItem(LOCALE_KEY, next)
  } catch { /* ignore storage errors */ }
  for (const listener of listeners) listener()
}

export function interpolate(template: string, vars?: Record<string, string | number>): string {
  if (!vars) return template
  return template.replace(/\{(\w+)\}/g, (_, key: string) =>
    Object.prototype.hasOwnProperty.call(vars, key) ? String(vars[key]) : `{${key}}`,
  )
}

/** Module-level translator for non-React utilities (reads live locale). */
export function tr(zh: string, en: string, vars?: Record<string, string | number>): string {
  return interpolate(currentLocale === 'en-US' ? en : zh, vars)
}

export interface I18nContextValue {
  locale: Locale
  isEn: boolean
  setLocale: (next: Locale) => void
  toggleLocale: () => void
  t: (zh: string, en: string, vars?: Record<string, string | number>) => string
}

const I18nContext = createContext<I18nContextValue>({
  locale: currentLocale,
  isEn: currentLocale === 'en-US',
  setLocale: setAppLocale,
  toggleLocale: () => setAppLocale(currentLocale === 'en-US' ? 'zh-CN' : 'en-US'),
  t: tr,
})

export function I18nProvider({children}: {children: ReactNode}) {
  const [locale, setLocaleState] = useState<Locale>(() => currentLocale)

  useEffect(() => {
    const sync = () => setLocaleState(currentLocale)
    listeners.add(sync)
    const onStorage = (event: StorageEvent) => {
      if (event.key === LOCALE_KEY && (event.newValue === 'zh-CN' || event.newValue === 'en-US')) {
        currentLocale = event.newValue
        applyDocumentLang(currentLocale)
        setLocaleState(currentLocale)
      }
    }
    window.addEventListener('storage', onStorage)
    applyDocumentLang(locale)
    return () => {
      listeners.delete(sync)
      window.removeEventListener('storage', onStorage)
    }
  }, [locale])

  const setLocale = useCallback((next: Locale) => {
    setAppLocale(next)
  }, [])

  const toggleLocale = useCallback(() => {
    setAppLocale(currentLocale === 'en-US' ? 'zh-CN' : 'en-US')
  }, [])

  const t = useCallback(
    (zh: string, en: string, vars?: Record<string, string | number>) =>
      interpolate(locale === 'en-US' ? en : zh, vars),
    [locale],
  )

  const value = useMemo<I18nContextValue>(
    () => ({locale, isEn: locale === 'en-US', setLocale, toggleLocale, t}),
    [locale, setLocale, toggleLocale, t],
  )

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext)
}
