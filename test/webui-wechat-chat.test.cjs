/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const ts = require('typescript')

function loadTsModule(relPath, extraDeps = {}, extraGlobals = {}) {
  const filename = path.join(__dirname, '..', relPath)
  const source = ts.transpileModule(fs.readFileSync(filename, 'utf8'), {
    fileName: filename,
    compilerOptions: {
      target: ts.ScriptTarget.ES2021,
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.ReactJSX,
    },
  }).outputText
  const exports = {}
  const mod = {exports}
  vm.runInNewContext(source, {
    exports,
    module: mod,
    require: name => extraDeps[name] || {},
    ...extraGlobals,
  })
  return mod.exports
}

test('wechat-time formats conversation list and message divider labels accurately', () => {
  const {
    formatClock,
    formatConversationTime,
    formatMessageDividerTime,
    shouldShowTimeDivider,
  } = loadTsModule('webui/src/lib/wechat-time.ts')

  const now = new Date(2026, 11, 10, 15, 30, 0).getTime()
  const today = Math.floor(new Date(2026, 11, 10, 9, 5, 0).getTime() / 1000)
  const yesterday = Math.floor(new Date(2026, 11, 9, 22, 18, 0).getTime() / 1000)
  const threeDaysAgo = Math.floor(new Date(2026, 11, 7, 11, 0, 0).getTime() / 1000)
  const earlierThisYear = Math.floor(new Date(2026, 4, 3, 8, 45, 0).getTime() / 1000)
  const lastYear = Math.floor(new Date(2025, 10, 20, 19, 12, 0).getTime() / 1000)

  assert.equal(formatClock(today), '09:05')
  assert.equal(formatConversationTime(today, now), '09:05')
  assert.equal(formatConversationTime(yesterday, now), '昨天')
  assert.equal(formatConversationTime(threeDaysAgo, now), '周一')
  assert.equal(formatConversationTime(earlierThisYear, now), '5/3')
  assert.equal(formatConversationTime(lastYear, now), '25/11/20')

  assert.equal(formatMessageDividerTime(today, now), '09:05')
  assert.equal(formatMessageDividerTime(yesterday, now), '昨天 22:18')
  assert.equal(formatMessageDividerTime(threeDaysAgo, now), '周一 11:00')
  assert.equal(formatMessageDividerTime(earlierThisYear, now), '5月3日 08:45')
  assert.equal(formatMessageDividerTime(lastYear, now), '2025年11月20日 19:12')

  assert.equal(shouldShowTimeDivider(undefined, today), true)
  assert.equal(shouldShowTimeDivider(today, today + 120), false)
  assert.equal(shouldShowTimeDivider(today, today + 300), true)
  assert.equal(shouldShowTimeDivider(yesterday, today), true)
})

test('MessageComposer sends on Enter, inserts newline on Shift+Enter, and respects IME composition', async () => {
  const slots = []
  const pendingEffects = []
  let cursor = 0
  let dirty = false
  let tree
  let sendCalls = 0
  const document = {body: {}, visibilityState: 'visible', addEventListener() {}, removeEventListener() {}}
  const element = {style: {}, scrollHeight: 72, isConnected: true, getClientRects: () => [{}]}
  const editor = {
    element,
    selectionStart: 4,
    selectionEnd: 4,
    focus() {},
    setSelectionRange(start, end) {
      editor.selectionStart = start
      editor.selectionEnd = end
    },
  }
  const effect = (callback, deps) => {
    const index = cursor++
    const previous = slots[index]
    if (!previous || deps.some((v, i) => !Object.is(v, previous.deps[i]))) {
      slots[index] = {deps, cleanup: previous?.cleanup}
      pendingEffects.push(() => {
        slots[index].cleanup?.()
        slots[index].cleanup = callback()
      })
    }
  }
  const react = {
    useId: () => 'enter-fixture',
    useEffect: effect,
    useLayoutEffect: effect,
    useState: initial => {
      const index = cursor++
      if (!slots[index]) slots[index] = {value: initial}
      return [slots[index].value, next => {
        const value = typeof next === 'function' ? next(slots[index].value) : next
        if (!Object.is(value, slots[index].value)) {
          slots[index].value = value
          dirty = true
        }
      }]
    },
    useRef: initial => {
      const index = cursor++
      if (!slots[index]) slots[index] = {current: initial}
      return slots[index]
    },
  }
  const jsx = (type, props) => ({type, props})
  const draft = {body: '你好微信'}
  const exports = loadTsModule('webui/src/features/message-composer.tsx', {
    react,
    'react/jsx-runtime': {jsx, jsxs: jsx},
    '@/lib/request-id': {createRequestId: () => 'req-1'},
    '@/lib/messages-api': {
      messagesApi: {
        send: async () => {
          sendCalls++
          return {id: 100 + sendCalls}
        },
      },
      messageError: err => err.message,
    },
    '@/lib/composer-mentions': {
      composerMentions: body => ({body}),
      replaceMentionRange: tokens => tokens,
      editMentions: (_prev, _next, tokens) => tokens,
      mentionQuery: () => null,
    },
    './message-editor': {MessageEditor: 'MessageEditor'},
    '@/components/ui/button': {Button: 'Button'},
  }, {
    document,
    window: {innerHeight: 900, innerWidth: 1280, addEventListener() {}, removeEventListener() {}},
    requestAnimationFrame: cb => cb(),
    ResizeObserver: class {observe() {} disconnect() {}},
  })

  const visit = (node, cb) => {
    if (!node || typeof node !== 'object') return
    if (Array.isArray(node)) {node.forEach(item => visit(item, cb)); return}
    cb(node)
    visit(node.props?.children, cb)
  }
  const render = () => {
    let tries = 0
    do {
      assert(tries++ < 15)
      dirty = false
      cursor = 0
      tree = exports.MessageComposer({
        token: 'tok',
        contact: {wxId: 'peer', kind: 'contact'},
        online: true,
        draft,
        quote: null,
        onSent() {},
        onClearQuote() {},
        onAuthError() {},
      })
      visit(tree, n => {if (n.type === 'MessageEditor') n.props.ref.current = editor})
      while (pendingEffects.length) pendingEffects.shift()()
    } while (dirty)
  }
  const getEditorProps = () => {
    let props
    visit(tree, n => {if (n.type === 'MessageEditor') props = n.props})
    return props
  }

  render()

  // 1. IME composing Enter must NOT send or preventDefault
  let prevented = false
  getEditorProps().onKeyDown({
    key: 'Enter',
    keyCode: 229,
    nativeEvent: {isComposing: true},
    preventDefault() {prevented = true},
  })
  assert.equal(prevented, false)
  assert.equal(sendCalls, 0)

  // 2. Shift+Enter inserts a newline instead of sending
  prevented = false
  getEditorProps().onKeyDown({
    key: 'Enter',
    shiftKey: true,
    nativeEvent: {isComposing: false},
    preventDefault() {prevented = true},
  })
  render()
  assert.equal(prevented, true)
  assert.equal(sendCalls, 0)
  assert.equal(draft.body, '你好微信\n')

  // 3. Plain Enter submits immediately
  prevented = false
  getEditorProps().onKeyDown({
    key: 'Enter',
    nativeEvent: {isComposing: false},
    preventDefault() {prevented = true},
  })
  for (let i = 0; i < 6; i++) await Promise.resolve()
  render()
  assert.equal(prevented, true)
  assert.equal(sendCalls, 1)
  assert.equal(draft.body, '')

  slots.forEach(slot => slot?.cleanup?.())
})

test('setEditorSelection anchors caret before trailing placeholder <br> (never at offset 1)', () => {
  class FakeElement {
    constructor(tagName) {
      this.nodeType = 1
      this.tagName = tagName.toUpperCase()
      this.attrs = new Map()
      this.childNodes = []
    }
    setAttribute(k, v) {this.attrs.set(k, v)}
    hasAttribute(k) {return this.attrs.has(k)}
    getAttribute(k) {return this.attrs.get(k) ?? null}
  }
  const {setEditorSelection} = loadTsModule('webui/src/lib/rich-editor.ts', {
    './wechat-emoji': {wechatEmojiByText: new Map()},
  }, {Element: FakeElement})

  const placeholderBr = new FakeElement('br')
  placeholderBr.setAttribute('data-editor-placeholder', '')
  let recordedRange = null
  const selection = {removeAllRanges() {}, addRange(r) {recordedRange = r}}
  const root = Object.assign(new FakeElement('div'), {
    childNodes: [placeholderBr],
    ownerDocument: {
      createRange: () => ({
        setStart(node, offset) {this.startNode = node; this.startOffset = offset},
        setEnd(node, offset) {this.endNode = node; this.endOffset = offset},
      }),
      getSelection: () => selection,
    },
  })

  setEditorSelection(root, 0, 0)
  assert.equal(recordedRange.startNode, root)
  assert.equal(recordedRange.startOffset, 0)
  assert.equal(recordedRange.endOffset, 0)

  // Also after a trailing newline: [Text("hi"), <br>, <br data-editor-placeholder>]
  const textNode = {nodeType: 3, textContent: 'hi', childNodes: []}
  const newlineBr = new FakeElement('br')
  root.childNodes = [textNode, newlineBr, placeholderBr]
  setEditorSelection(root, 3, 3)
  assert.equal(recordedRange.startNode, root)
  assert.equal(recordedRange.startOffset, 2)
  assert.equal(recordedRange.endOffset, 2)
})
