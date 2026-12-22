import {forwardRef, useEffect, useImperativeHandle, useLayoutEffect, useRef, type KeyboardEvent, type ClipboardEvent} from 'react'
import {cn} from '@/lib/utils'
import {useI18n} from '@/lib/i18n'
import {editorHasPlainEmoji, editorSelection, editorText, renderEditor, setEditorSelection} from '@/lib/rich-editor'

export interface MessageEditorHandle {
  element: HTMLDivElement | null
  focus: () => void
  clear: () => void
  setSelectionRange: (start: number, end: number) => void
  readonly selectionStart: number
  readonly selectionEnd: number
  readonly isComposing: boolean
}
interface MessageEditorProps {
  value: string
  disabled: boolean
  group: boolean
  expanded: boolean
  fullHeight?: boolean
  controls?: string
  activeDescendant?: string
  onChange: (value: string, start: number, end: number) => void
  onSelect: (value: string, start: number, end: number) => void
  onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void
  onPaste: (event: ClipboardEvent<HTMLDivElement>) => void
  onCompositionStart: () => void
  onCompositionEnd: () => void
}

export const MessageEditor = forwardRef<MessageEditorHandle, MessageEditorProps>(function MessageEditor(props, forwardedRef) {
  const {t} = useI18n()
  const element = useRef<HTMLDivElement>(null)
  const composing = useRef(false)
  const caret = useRef({start: props.value.length, end: props.value.length})
  const lastPropValue = useRef(props.value)
  const pendingClearPrefix = useRef<string | null>(null)
  const latest = useRef(props)
  latest.current = props
  const readCaret = () => element.current && editorSelection(element.current) || caret.current
  useImperativeHandle(forwardedRef, () => ({
    get element() {return element.current},
    focus: () => {
      if (element.current && element.current.ownerDocument.activeElement !== element.current) {
        element.current.focus()
      }
    },
    clear: () => {
      const root = element.current
      caret.current = {start: 0, end: 0}
      if (!root) return
      if (composing.current) {
        const existing = editorText(root)
        if (existing) pendingClearPrefix.current = existing
        return
      }
      pendingClearPrefix.current = null
      const focused = root.ownerDocument.activeElement === root
      renderEditor(root, '')
      root.dataset.empty = 'true'
      if (focused) setEditorSelection(root, 0, 0)
    },
    setSelectionRange: (start, end) => {
      if (composing.current) return
      caret.current = {start, end}
      const root = element.current
      if (!root) return
      const current = editorSelection(root)
      if (current && current.start === start && current.end === end) return
      setEditorSelection(root, start, end)
    },
    get selectionStart() {return readCaret().start},
    get selectionEnd() {return readCaret().end},
    get isComposing() {return composing.current},
  }), [])
  useLayoutEffect(() => {
    const prevValue = lastPropValue.current
    lastPropValue.current = props.value
    const root = element.current
    if (!root) return
    if (composing.current) {
      if (props.value === '' && prevValue !== '') {
        pendingClearPrefix.current = prevValue
      }
      return
    }
    pendingClearPrefix.current = null
    if (editorText(root) !== props.value || editorHasPlainEmoji(root) || !root.childNodes.length) {
      const selection = readCaret(), focused = root.ownerDocument.activeElement === root
      renderEditor(root, props.value)
      caret.current = {start: Math.min(selection.start, props.value.length), end: Math.min(selection.end, props.value.length)}
      if (focused) setEditorSelection(root, caret.current.start, caret.current.end)
    }
  }, [props.value])
  useEffect(() => {
    const changed = () => {
      const root = element.current
      if (!root || composing.current) return
      const selection = editorSelection(root)
      if (!selection) return
      caret.current = selection
      latest.current.onSelect(editorText(root), selection.start, selection.end)
    }
    document.addEventListener('selectionchange', changed)
    return () => document.removeEventListener('selectionchange', changed)
  }, [])
  const changed = () => {
    const root = element.current
    if (!root) return
    if (latest.current.disabled) {
      if (!composing.current && editorText(root) !== latest.current.value) {
        renderEditor(root, latest.current.value)
      }
      return
    }
    // During IME composition (Chinese/Japanese/Korean pinyin input), never trigger React state
    // updates or DOM rewrites; only hide the placeholder immediately until compositionend commits.
    if (composing.current) {
      root.dataset.empty = root.textContent ? 'false' : 'true'
      return
    }
    const value = editorText(root), selection = readCaret()
    if (value.length > 4000) {
      renderEditor(root, props.value)
      setEditorSelection(root, Math.min(selection.start, props.value.length))
      return
    }
    let nextValue = value
    let nextStart = selection.start
    let nextEnd = selection.end
    if (editorHasPlainEmoji(root)) {
      renderEditor(root, value)
      const canonical = editorText(root)
      const delta = canonical.length - value.length
      nextValue = canonical
      nextStart = Math.max(0, Math.min(canonical.length, selection.start + delta))
      nextEnd = Math.max(nextStart, Math.min(canonical.length, selection.end + delta))
      setEditorSelection(root, nextStart, nextEnd)
    }
    caret.current = {start: nextStart, end: nextEnd}
    props.onChange(nextValue, nextStart, nextEnd)
  }
  // Keep contentEditable permanently true: toggling contentEditable false->true during send
  // tears down the Windows TSF/IME context in Chromium, causing the next typed key to bypass
  // the IME (e.g. typing "ok" produces literal "o" + underlined "ok"). Enforce disabled via
  // beforeinput/keydown/paste/cut/drop guards instead.
  return <div ref={element} id="message-body" role={props.group ? 'combobox' : 'textbox'} aria-label={t('消息内容', 'Message body')} aria-multiline="true" aria-disabled={props.disabled}
    aria-autocomplete={props.group ? 'list' : undefined} aria-haspopup={props.group ? 'listbox' : undefined}
    aria-expanded={props.group ? props.expanded : undefined} aria-controls={props.controls} aria-activedescendant={props.activeDescendant}
    contentEditable suppressContentEditableWarning data-placeholder={t('输入消息…', 'Type a message…')} data-empty={composing.current ? 'false' : String(!props.value)}
    title={t('Enter 发送 · Shift + Enter 换行', 'Enter to send · Shift + Enter for new line')} spellCheck={false}
    className={cn(
      'wx-scroll relative w-full overflow-y-auto whitespace-pre-wrap break-words bg-transparent text-[15px] leading-[1.45] text-foreground outline-none md:text-[14.5px]',
      props.fullHeight ? 'h-full min-h-0 flex-1 px-3 py-2.5' : 'min-h-[28px] max-h-40 px-1 py-1',
      'before:pointer-events-none before:absolute before:text-muted-foreground/65 data-[empty=true]:before:content-[attr(data-placeholder)]',
      props.disabled && 'cursor-not-allowed opacity-50',
    )}
    onBeforeInput={event => {if (props.disabled) event.preventDefault()}}
    onDrop={event => {if (props.disabled) event.preventDefault()}}
    onInput={changed}
    onKeyDown={event => {
      if (props.disabled) {
        if (!['Tab', 'Escape'].includes(event.key)) event.preventDefault()
        return
      }
      props.onKeyDown(event)
    }}
    onCompositionStart={() => {composing.current = true; props.onCompositionStart()}}
    onCompositionEnd={() => {
      composing.current = false
      props.onCompositionEnd()
      const root = element.current
      const stalePrefix = pendingClearPrefix.current
      pendingClearPrefix.current = null
      if (root && stalePrefix) {
        const currentText = editorText(root)
        if (currentText.startsWith(stalePrefix)) {
          const cleaned = currentText.slice(stalePrefix.length)
          renderEditor(root, cleaned)
          setEditorSelection(root, cleaned.length, cleaned.length)
          caret.current = {start: cleaned.length, end: cleaned.length}
          root.dataset.empty = cleaned ? 'false' : 'true'
          props.onChange(cleaned, cleaned.length, cleaned.length)
          return
        }
      }
      changed()
    }}
    onCopy={event => {
      const selection = readCaret()
      if (selection.start === selection.end) return
      event.preventDefault()
      event.clipboardData.setData('text/plain', props.value.slice(selection.start, selection.end))
    }}
    onCut={event => {
      const selection = readCaret()
      if (props.disabled || selection.start === selection.end) return
      event.preventDefault()
      event.clipboardData.setData('text/plain', props.value.slice(selection.start, selection.end))
      const value = props.value.slice(0, selection.start) + props.value.slice(selection.end)
      renderEditor(element.current!, value)
      setEditorSelection(element.current!, selection.start)
      caret.current = {start: selection.start, end: selection.start}
      props.onChange(value, selection.start, selection.start)
    }}
    onPaste={event => {
      if (props.disabled) {event.preventDefault(); return}
      props.onPaste(event)
      if (event.defaultPrevented) return
      event.preventDefault()
      const selection = readCaret(), current = element.current!
      const available = 4000 - props.value.length + selection.end - selection.start
      const text = event.clipboardData.getData('text/plain').replace(/\r\n?/g, '\n').slice(0, Math.max(0, available)).replace(/[\uD800-\uDBFF]$/, '')
      const value = props.value.slice(0, selection.start) + text + props.value.slice(selection.end)
      renderEditor(current, value)
      const position = selection.start + text.length
      setEditorSelection(current, position)
      caret.current = {start: position, end: position}
      props.onChange(value, position, position)
    }} />
})
