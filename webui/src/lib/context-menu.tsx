import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from 'react'
import {createPortal} from 'react-dom'
import {
  ClipboardPaste,
  Copy,
  Download,
  ExternalLink,
  Link2,
  Moon,
  RefreshCw,
  Scissors,
  Sparkles,
  Sun,
  TextSelect,
} from 'lucide-react'
import {useI18n} from '@/lib/i18n'
import {appToast} from '@/lib/app-feedback'
import {isMotionEnabled, setMotionEnabled, usePresence} from '@/lib/motion'
import {cn} from '@/lib/utils'

export const CLOSE_OTHER_CONTEXT_MENUS_EVENT = 'wx:close-other-context-menus'
export const CLOSE_GLOBAL_CONTEXT_MENU_EVENT = 'wx:close-global-context-menu'

export interface ContextMenuItemSpec {
  id: string
  icon?: ReactNode
  label: string
  hint?: string
  danger?: boolean
  disabled?: boolean
  title?: string
  onSelect: () => void
}

export interface ContextMenuSection {
  id: string
  title?: string
  items: ContextMenuItemSpec[]
}

export interface ContextMenuEventContext {
  target: HTMLElement
  x: number
  y: number
  selectedText: string
}

export type ContextMenuContributor = (
  ctx: ContextMenuEventContext,
) => ContextMenuSection | ContextMenuSection[] | null | undefined

const contributorRegistry = new WeakMap<HTMLElement, Set<ContextMenuContributor>>()

export function closeGlobalContextMenu() {
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(CLOSE_GLOBAL_CONTEXT_MENU_EVENT))
  }
}

export function closeOtherContextMenus() {
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(CLOSE_OTHER_CONTEXT_MENUS_EVENT))
  }
}

/** HTTP-safe clipboard copy helper (falls back to execCommand on non-HTTPS LAN origins). */
export async function copyTextToClipboard(text: string, toastText?: string): Promise<boolean> {
  if (!text) return false
  let ok = false
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      ok = true
    }
  } catch {
    // Fall back to execCommand below
  }
  if (!ok) {
    try {
      const area = document.createElement('textarea')
      area.value = text
      area.setAttribute('readonly', '')
      area.style.position = 'fixed'
      area.style.left = '-9999px'
      area.style.top = '0'
      area.style.opacity = '0'
      document.body.appendChild(area)
      area.focus()
      area.select()
      try {
        area.setSelectionRange(0, text.length)
      } catch {
        // Ignore on browsers that reject setSelectionRange
      }
      ok = document.execCommand('copy')
      area.remove()
    } catch {
      ok = false
    }
  }
  if (ok && toastText !== '') {
    appToast(toastText || '已复制', 'success')
  }
  return ok
}

/** Registers a context-menu contributor for a mounted DOM element without prop drilling. */
export function useContextMenuContributor(
  ref: RefObject<HTMLElement | null>,
  contributor: ContextMenuContributor | null | undefined,
) {
  const latest = useRef<ContextMenuContributor | null | undefined>(contributor)
  latest.current = contributor

  useEffect(() => {
    const el = ref.current
    if (!el) return
    const wrapper: ContextMenuContributor = ctx => latest.current?.(ctx)
    let bucket = contributorRegistry.get(el)
    if (!bucket) {
      bucket = new Set()
      contributorRegistry.set(el, bucket)
    }
    bucket.add(wrapper)
    return () => {
      const current = contributorRegistry.get(el)
      if (!current) return
      current.delete(wrapper)
      if (current.size === 0) contributorRegistry.delete(el)
    }
  }, [ref])
}

function isEditableInput(el: HTMLElement | null): el is HTMLInputElement | HTMLTextAreaElement {
  if (!el) return false
  if (el instanceof HTMLTextAreaElement) return true
  if (el instanceof HTMLInputElement) {
    const nonTextTypes = new Set(['button', 'checkbox', 'color', 'file', 'hidden', 'image', 'radio', 'range', 'reset', 'submit'])
    return !nonTextTypes.has(el.type)
  }
  return false
}

function findEditableTarget(target: HTMLElement | null): HTMLElement | null {
  let node: HTMLElement | null = target
  while (node && node !== document.body) {
    if (isEditableInput(node)) return node
    if (node.isContentEditable) {
      // Find root contenteditable host
      let root = node
      while (root.parentElement?.isContentEditable) {
        root = root.parentElement
      }
      return root
    }
    node = node.parentElement
  }
  return null
}

function setNativeInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = el instanceof HTMLTextAreaElement
    ? HTMLTextAreaElement.prototype
    : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  if (setter) setter.call(el, value)
  else el.value = value
  el.dispatchEvent(new Event('input', {bubbles: true}))
}

function replaceInputRange(
  el: HTMLInputElement | HTMLTextAreaElement,
  start: number,
  end: number,
  replacement: string,
) {
  const nextValue = el.value.slice(0, start) + replacement + el.value.slice(end)
  setNativeInputValue(el, nextValue)
  const caret = start + replacement.length
  el.focus()
  try {
    el.setSelectionRange(caret, caret)
  } catch {
    // Some input types (e.g. email/number) do not support setSelectionRange
  }
}

function triggerDirectDownload(url: string, filename: string) {
  const link = document.createElement('a')
  link.href = url
  link.download = filename
  document.body.appendChild(link)
  link.click()
  link.remove()
}

interface MenuState {
  x: number
  y: number
  sections: ContextMenuSection[]
}

function GlobalMenuItem({
  item,
  onAfterSelect,
}: {
  item: ContextMenuItemSpec
  onAfterSelect: () => void
}) {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={item.disabled}
      title={item.title}
      onClick={() => {
        if (item.disabled) return
        onAfterSelect()
        item.onSelect()
      }}
      className={cn(
        'flex w-full cursor-pointer items-center gap-2.5 rounded-[8px] px-2.5 py-1.5 text-left text-[13px] leading-snug transition-colors outline-none',
        item.disabled
          ? 'cursor-not-allowed opacity-45'
          : item.danger
            ? 'text-destructive hover:bg-destructive/10 focus-visible:bg-destructive/10'
            : 'text-popover-foreground hover:bg-foreground/[0.06] focus-visible:bg-foreground/[0.06]',
      )}
    >
      {item.icon && (
        <span className={cn('flex size-4 shrink-0 items-center justify-center', item.danger ? 'text-destructive' : 'text-muted-foreground')}>
          {item.icon}
        </span>
      )}
      <span className="min-w-0 flex-1 truncate font-medium">{item.label}</span>
      {item.hint && (
        <span className="shrink-0 text-[11px] font-normal text-muted-foreground">
          {item.hint}
        </span>
      )}
    </button>
  )
}

export function GlobalContextMenuProvider({
  theme,
  onToggleTheme,
  children,
}: {
  theme?: 'light' | 'dark'
  onToggleTheme?: () => void
  children: ReactNode
}) {
  const {t} = useI18n()
  const [state, setState] = useState<MenuState | null>(null)
  const lastStateRef = useRef<MenuState | null>(null)
  if (state) lastStateRef.current = state
  const {mounted, phase} = usePresence(Boolean(state), 135)
  const displayState = state || (mounted ? lastStateRef.current : null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{left: number; top: number; origin: string} | null>(null)
  const themeRef = useRef({theme, onToggleTheme})
  themeRef.current = {theme, onToggleTheme}
  const tRef = useRef(t)
  tRef.current = t

  const close = useCallback(() => setState(null), [])

  const openForTarget = useCallback((target: HTMLElement, clientX: number, clientY: number) => {
    const tr = tRef.current
    const sections: ContextMenuSection[] = []

    const editable = findEditableTarget(target)
    const rawSelection = window.getSelection?.()?.toString() || ''
    const trimmedSelection = rawSelection.trim()

    // 1. Editable inputs / textareas / contenteditable
    if (editable) {
      if (isEditableInput(editable)) {
        const readOnly = editable.readOnly || editable.disabled
        const start = editable.selectionStart ?? 0
        const end = editable.selectionEnd ?? start
        const selected = start !== end ? editable.value.slice(start, end) : ''
        const canPaste = !readOnly && typeof navigator !== 'undefined' && Boolean(navigator.clipboard?.readText)
        const items: ContextMenuItemSpec[] = []
        if (!readOnly) {
          items.push({
            id: 'edit-cut',
            icon: <Scissors className="size-4" />,
            label: tr('剪切', 'Cut'),
            disabled: !selected,
            onSelect: () => {
              void copyTextToClipboard(selected)
              replaceInputRange(editable, start, end, '')
            },
          })
        }
        items.push({
          id: 'edit-copy',
          icon: <Copy className="size-4" />,
          label: tr('复制', 'Copy'),
          disabled: !selected,
          onSelect: () => {
            void copyTextToClipboard(selected)
          },
        })
        if (!readOnly) {
          items.push({
            id: 'edit-paste',
            icon: <ClipboardPaste className="size-4" />,
            label: tr('粘贴', 'Paste'),
            hint: canPaste ? undefined : 'Ctrl+V',
            disabled: !canPaste,
            title: canPaste ? undefined : tr('当前非 HTTPS 环境请使用键盘快捷键粘贴', 'Use keyboard shortcut to paste on HTTP'),
            onSelect: () => {
              void navigator.clipboard.readText()
                .then(clip => {
                  if (clip) replaceInputRange(editable, start, end, clip)
                })
                .catch(() => {
                  editable.focus()
                })
            },
          })
        }
        items.push({
          id: 'edit-select-all',
          icon: <TextSelect className="size-4" />,
          label: tr('全选', 'Select all'),
          disabled: !editable.value,
          onSelect: () => {
            editable.focus()
            editable.select()
          },
        })
        sections.push({id: 'editable', items})
      } else {
        // contenteditable host
        const selection = window.getSelection()
        const savedRange = selection && selection.rangeCount > 0 ? selection.getRangeAt(0).cloneRange() : null
        const selected = savedRange && editable.contains(savedRange.commonAncestorContainer)
          ? savedRange.toString()
          : ''
        const canPaste = typeof navigator !== 'undefined' && Boolean(navigator.clipboard?.readText)
        const restoreRange = () => {
          editable.focus()
          if (savedRange) {
            const sel = window.getSelection()
            sel?.removeAllRanges()
            sel?.addRange(savedRange)
          }
        }
        sections.push({
          id: 'contenteditable',
          items: [
            {
              id: 'ce-cut',
              icon: <Scissors className="size-4" />,
              label: tr('剪切', 'Cut'),
              disabled: !selected,
              onSelect: () => {
                void copyTextToClipboard(selected)
                restoreRange()
                document.execCommand('delete')
              },
            },
            {
              id: 'ce-copy',
              icon: <Copy className="size-4" />,
              label: tr('复制', 'Copy'),
              disabled: !selected,
              onSelect: () => {
                void copyTextToClipboard(selected)
              },
            },
            {
              id: 'ce-paste',
              icon: <ClipboardPaste className="size-4" />,
              label: tr('粘贴', 'Paste'),
              hint: canPaste ? undefined : 'Ctrl+V',
              disabled: !canPaste,
              onSelect: () => {
                void navigator.clipboard.readText()
                  .then(clip => {
                    if (!clip) return
                    restoreRange()
                    document.execCommand('insertText', false, clip)
                  })
                  .catch(() => editable.focus())
              },
            },
            {
              id: 'ce-select-all',
              icon: <TextSelect className="size-4" />,
              label: tr('全选', 'Select all'),
              disabled: !(editable.textContent || '').length,
              onSelect: () => {
                editable.focus()
                const range = document.createRange()
                range.selectNodeContents(editable)
                const sel = window.getSelection()
                sel?.removeAllRanges()
                sel?.addRange(range)
              },
            },
          ],
        })
      }
    } else {
      // 2. Selected text (outside editable inputs)
      if (trimmedSelection) {
        sections.push({
          id: 'selection',
          items: [
            {
              id: 'copy-selection',
              icon: <Copy className="size-4" />,
              label: tr('复制选中文字', 'Copy selected text'),
              onSelect: () => {
                void copyTextToClipboard(rawSelection)
              },
            },
          ],
        })
      }

      // 3. Hyperlink under cursor
      const anchor = target.closest('a[href]') as HTMLAnchorElement | null
      const hrefAttr = anchor?.getAttribute('href')?.trim() || ''
      if (anchor && hrefAttr && !hrefAttr.startsWith('#') && !hrefAttr.toLowerCase().startsWith('javascript:')) {
        const resolvedHref = anchor.href || hrefAttr
        sections.push({
          id: 'link',
          items: [
            {
              id: 'open-link',
              icon: <ExternalLink className="size-4" />,
              label: tr('在新标签页打开链接', 'Open link in new tab'),
              onSelect: () => {
                window.open(resolvedHref, '_blank', 'noopener,noreferrer')
              },
            },
            {
              id: 'copy-link',
              icon: <Link2 className="size-4" />,
              label: tr('复制链接', 'Copy link'),
              onSelect: () => {
                void copyTextToClipboard(resolvedHref)
              },
            },
          ],
        })
      }

      // 4. Ancestor component contributors (innermost -> outermost, e.g. MediaAttachment/VoiceMessage -> ChatMessageCard)
      const ctx: ContextMenuEventContext = {
        target,
        x: clientX,
        y: clientY,
        selectedText: trimmedSelection,
      }
      const contributedSections: ContextMenuSection[] = []
      let node: HTMLElement | null = target
      while (node) {
        const bucket = contributorRegistry.get(node)
        if (bucket) {
          for (const contributor of bucket) {
            const res = contributor(ctx)
            if (!res) continue
            const list = Array.isArray(res) ? res : [res]
            for (const sec of list) {
              if (sec.items.length > 0) contributedSections.push(sec)
            }
          }
        }
        node = node.parentElement
      }
      sections.push(...contributedSections)

      // 5. Standalone <img> outside media contributors (e.g. Moments photos / Lightbox)
      const hasMediaSection = contributedSections.some(s => s.id.startsWith('media-') || s.id === 'voice-media' || s.id === 'video-account')
      if (!hasMediaSection) {
        const img = target.closest('img') as HTMLImageElement | null
        const src = img?.currentSrc || img?.src || ''
        if (img && src && !img.closest('[data-slot="message-avatar"], [data-slot="contact-avatar"]')) {
          const imgItems: ContextMenuItemSpec[] = [
            {
              id: 'img-download',
              icon: <Download className="size-4" />,
              label: tr('下载图片', 'Download image'),
              onSelect: () => {
                const name = (img.alt || 'image').replace(/[/\\:*?"<>|]/g, '_')
                triggerDirectDownload(src, name)
              },
            },
          ]
          if (/^https?:\/\//i.test(src)) {
            imgItems.push({
              id: 'img-copy-url',
              icon: <Link2 className="size-4" />,
              label: tr('复制图片链接', 'Copy image URL'),
              onSelect: () => {
                void copyTextToClipboard(src)
              },
            })
          }
          sections.push({id: 'standalone-image', items: imgItems})
        }
      }
    }

    // 6. Fallback app-level menu when right-clicking blank space / chrome
    if (sections.length === 0) {
      const fallbackItems: ContextMenuItemSpec[] = []
      const {theme: curTheme, onToggleTheme: toggleTheme} = themeRef.current
      if (toggleTheme) {
        fallbackItems.push({
          id: 'app-toggle-theme',
          icon: curTheme === 'dark' ? <Sun className="size-4" /> : <Moon className="size-4" />,
          label: curTheme === 'dark' ? tr('切换浅色外观', 'Switch to light mode') : tr('切换深色外观', 'Switch to dark mode'),
          onSelect: () => toggleTheme(),
        })
      }
      const curMotion = isMotionEnabled()
      fallbackItems.push({
        id: 'app-toggle-motion',
        icon: <Sparkles className="size-4" />,
        label: curMotion ? tr('关闭界面动画', 'Disable animations') : tr('开启界面动画', 'Enable animations'),
        onSelect: () => {
          setMotionEnabled(!curMotion)
          appToast(curMotion ? tr('已关闭界面动画', 'Animations disabled') : tr('已开启界面动画', 'Animations enabled'), 'success')
        },
      })
      fallbackItems.push({
        id: 'app-reload',
        icon: <RefreshCw className="size-4" />,
        label: tr('刷新页面', 'Reload page'),
        onSelect: () => window.location.reload(),
      })
      sections.push({id: 'app-fallback', items: fallbackItems})
    }

    closeOtherContextMenus()
    setState({x: clientX, y: clientY, sections})
  }, [])

  // Global document right-click override (bubble phase so specialized handlers like ContactContextMenu take priority)
  useEffect(() => {
    const onContextMenu = (event: MouseEvent) => {
      if (event.defaultPrevented) return
      event.preventDefault()
      const target = event.target instanceof HTMLElement ? event.target : document.body
      if (menuRef.current && menuRef.current.contains(target)) return
      openForTarget(target, event.clientX, event.clientY)
    }
    const onExternalClose = () => setState(null)

    document.addEventListener('contextmenu', onContextMenu)
    window.addEventListener(CLOSE_GLOBAL_CONTEXT_MENU_EVENT, onExternalClose)
    return () => {
      document.removeEventListener('contextmenu', onContextMenu)
      window.removeEventListener(CLOSE_GLOBAL_CONTEXT_MENU_EVENT, onExternalClose)
    }
  }, [openForTarget])

  // Mobile/touch long-press on message cards opens the exact same custom context menu
  useEffect(() => {
    let timer: number | null = null
    let startX = 0
    let startY = 0
    let targetEl: HTMLElement | null = null

    const clear = () => {
      if (timer !== null) {
        window.clearTimeout(timer)
        timer = null
      }
      targetEl = null
    }

    const onPointerDown = (event: PointerEvent) => {
      if (event.pointerType !== 'touch') return
      const target = event.target instanceof HTMLElement ? event.target : null
      if (!target || !target.closest('[data-message-card]')) return
      if (target.closest('input, textarea, [contenteditable="true"]')) return
      startX = event.clientX
      startY = event.clientY
      targetEl = target
      timer = window.setTimeout(() => {
        const el = targetEl
        timer = null
        targetEl = null
        if (el) openForTarget(el, startX, startY)
      }, 520)
    }

    const onPointerMove = (event: PointerEvent) => {
      if (timer === null) return
      if (Math.hypot(event.clientX - startX, event.clientY - startY) > 10) clear()
    }

    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('pointermove', onPointerMove, true)
    document.addEventListener('pointerup', clear, true)
    document.addEventListener('pointercancel', clear, true)
    return () => {
      clear()
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('pointermove', onPointerMove, true)
      document.removeEventListener('pointerup', clear, true)
      document.removeEventListener('pointercancel', clear, true)
    }
  }, [openForTarget])

  useLayoutEffect(() => {
    if (!state) return
    const el = menuRef.current
    const margin = 8
    const width = el?.offsetWidth || 216
    const height = el?.offsetHeight || 200
    const maxLeft = Math.max(margin, window.innerWidth - width - margin)
    const maxTop = Math.max(margin, window.innerHeight - height - margin)
    const flipX = state.x + width + margin > window.innerWidth
    const flipY = state.y + height + margin > window.innerHeight
    const left = flipX
      ? Math.max(margin, state.x - width)
      : Math.min(maxLeft, Math.max(margin, state.x))
    const top = flipY
      ? Math.max(margin, state.y - height)
      : Math.min(maxTop, Math.max(margin, state.y))
    setPos({left, top, origin: `${flipX ? 'right' : 'left'} ${flipY ? 'bottom' : 'top'}`})
  }, [state])

  useEffect(() => {
    if (!state) return
    const onPointerDown = (event: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        close()
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        close()
        return
      }
      if (!menuRef.current) return
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Home' || event.key === 'End') {
        const items = [...menuRef.current.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)')]
        if (!items.length) return
        event.preventDefault()
        const idx = items.indexOf(document.activeElement as HTMLButtonElement)
        let next = 0
        if (event.key === 'Home') next = 0
        else if (event.key === 'End') next = items.length - 1
        else if (event.key === 'ArrowDown') next = idx < 0 ? 0 : (idx + 1) % items.length
        else next = idx <= 0 ? items.length - 1 : idx - 1
        items[next]?.focus()
      }
    }
    const onScroll = (event: Event) => {
      if (menuRef.current && event.target instanceof Node && menuRef.current.contains(event.target)) return
      close()
    }
    const onWindowChange = () => close()

    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('keydown', onKeyDown)
    window.addEventListener('scroll', onScroll, true)
    window.addEventListener('resize', onWindowChange)
    window.addEventListener('blur', onWindowChange)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('scroll', onScroll, true)
      window.removeEventListener('resize', onWindowChange)
      window.removeEventListener('blur', onWindowChange)
    }
  }, [state, close])

  return (
    <>
      {children}
      {mounted && displayState && typeof document !== 'undefined' && createPortal(
        <div
          ref={menuRef}
          role="menu"
          data-phase={phase}
          aria-label={t('右键菜单', 'Context menu')}
          onContextMenu={e => {
            e.preventDefault()
            e.stopPropagation()
          }}
          style={{
            left: pos ? `${pos.left}px` : `${displayState.x}px`,
            top: pos ? `${pos.top}px` : `${displayState.y}px`,
            transformOrigin: pos?.origin || 'left top',
            visibility: pos ? 'visible' : 'hidden',
          }}
          className="wx-menu-motion wx-popover-surface fixed z-[70] min-w-[200px] max-w-[268px] select-none rounded-[12px] border border-border/80 bg-popover p-1.5 text-popover-foreground shadow-xl"
        >
          {displayState.sections.map((section, sIdx) => (
            <div key={`${section.id}-${sIdx}`}>
              {sIdx > 0 && <div role="separator" className="my-1 h-px bg-border/60" />}
              {section.title && (
                <div className="px-2.5 pb-1 pt-0.5 text-[11px] font-medium text-muted-foreground truncate">
                  {section.title}
                </div>
              )}
              {section.items.map(item => (
                <GlobalMenuItem key={item.id} item={item} onAfterSelect={close} />
              ))}
            </div>
          ))}
        </div>,
        document.body,
      )}
    </>
  )
}
