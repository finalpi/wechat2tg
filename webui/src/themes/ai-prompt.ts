export interface BuildAiThemePromptOptions {
  idea?: string
  baseThemeJson?: string
  reservedIds: string[]
  isEn?: boolean
}

/**
 * Extracts a raw JSON object string from an AI response that may contain
 * Markdown code fences (```json ... ```) or brief surrounding prose.
 */
export function extractJsonCandidate(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return ''
  const fenced = trimmed.match(/```(?:json)?\s*([\s\S]*?)```/i)
  const candidate = fenced ? fenced[1].trim() : trimmed
  if (candidate.startsWith('{') && candidate.endsWith('}')) {
    return candidate
  }
  const first = candidate.indexOf('{')
  const last = candidate.lastIndexOf('}')
  if (first >= 0 && last > first) {
    return candidate.slice(first, last + 1).trim()
  }
  return candidate
}

/**
 * Builds a complete, schema-exact prompt so any external AI (ChatGPT, Claude, Gemini, DeepSeek)
 * can author a valid wechat2tg WebUI `.theme.json` plugin that imports on the first try.
 */
export function buildAiThemePrompt({
  idea = '',
  baseThemeJson,
  reservedIds,
  isEn = false,
}: BuildAiThemePromptOptions): string {
  const cleanIdea = idea.trim()
  const reserved = reservedIds.join(', ')

  const schemaSpec = `{
  "schemaVersion": 1,
  "id": "lowercase-slug-1-to-48-chars",
  "version": "1.0.0",
  "author": "ai",
  "name": { "zh": "中文主题名", "en": "English Name" },
  "description": { "zh": "一句话中文简介", "en": "One-line English description" },
  "preview": {
    "canvasLight": "#hex",
    "canvasDark": "#hex",
    "accent": "#hex",
    "bubbleInLight": "#hex",
    "bubbleOutLight": "#hex",
    "bubbleInDark": "#hex",
    "bubbleOutDark": "#hex"
  },
  "metaThemeColor": { "light": "#hex", "dark": "#hex" },
  "layout": {
    "navigation": "rail | sidebar | top",
    "sidebarPosition": "left | right",
    "frameStyle": "edge | floating",
    "railStyle": "neutral | tinted",
    "headerStyle": "floating | bar | minimal",
    "timelineWidth": "full | centered",
    "density": "compact | comfortable | spacious",
    "bubbleShape": "tail | pointer | rounded | sharp",
    "radiusStyle": "default | sharp | soft | round | pill",
    "composerStyle": "floating | bar | panel | card",
    "avatarShape": "circle | rounded | square",
    "avatarPosition": "bottom | top",
    "chrome": "flat | frosted",
    "unreadStyle": "pill | dot",
    "contactHeaderStyle": "titled | compact",
    "contactItemStyle": "card | compact | minimal",
    "contactFilterStyle": "tabs | pills | hidden",
    "messageLayout": "split | stream",
    "avatarVisibility": "both | incoming | none",
    "navVisibility": "show | hide",
    "sidebarVisibility": "show | hide",
    "headerVisibility": "show | hide",
    "timestampStyle": "inline | outside | hover",
    "dayDividerStyle": "line | pill | plain",
    "chatWallpaper": "none | dots | grid | pattern | aurora"
  },
  "tokens": {
    "light": {
      "--radius": "0.5rem",
      "--cf-bubble-radius": "16px",
      "--cf-bubble-group-radius": "6px",
      "--cf-bubble-tail-radius": "4px",
      "--cf-bg-canvas": "#ffffff",
      "--cf-bg-rail": "#f5f6f8",
      "--cf-bg-elevated": "#ffffff",
      "--cf-header-bg": "#ffffff",
      "--cf-composer-bg": "#ffffff",
      "--cf-rail-bg": "#f0f2f5",
      "--cf-rail-fg": "#555b66",
      "--cf-rail-active-bg": "rgb(59 130 246 / 14%)",
      "--cf-rail-active-fg": "#2563eb",
      "--cf-text-primary": "#181a1f",
      "--cf-text-muted": "#666d78",
      "--cf-border": "#e4e7ec",
      "--cf-border-subtle": "#eef0f4",
      "--cf-accent": "#2563eb",
      "--primary-foreground": "#ffffff",
      "--cf-selection-bg": "#2563eb",
      "--cf-selection-fg": "#ffffff",
      "--cf-bubble-in-bg": "#f2f4f7",
      "--cf-bubble-in-bg-hover": "#eaedf2",
      "--cf-bubble-in-border": "rgb(0 0 0 / 5%)",
      "--cf-bubble-in-fg": "#181a1f",
      "--cf-bubble-in-meta": "#737b88",
      "--cf-bubble-out-bg": "#dbeafe",
      "--cf-bubble-out-bg-hover": "#cfe4fe",
      "--cf-bubble-out-border": "rgb(37 99 235 / 14%)",
      "--cf-bubble-out-fg": "#111827",
      "--cf-bubble-out-meta": "#3b66a3"
    },
    "dark": {
      "...same CSS variable keys tuned for dark mode..."
    }
  }
}`

  if (isEn) {
    const goal = cleanIdea
      ? `Target style: ${cleanIdea}`
      : 'Target style: [Describe the style you want here, e.g. warm macOS Notes cream paper, retro green terminal, muted Nordic slate, etc.]'
    const baseBlock = baseThemeJson
      ? `\n\nReference base theme JSON (keep what works and refine it toward the target style, using a NEW id):\n\`\`\`json\n${baseThemeJson}\n\`\`\``
      : ''
    return `You are designing a custom theme plugin JSON for the wechat2tg WebUI chat app.

${goal}

Requirements:
1. Output ONLY one valid JSON code block (no comments, no trailing commas, no extra prose).
2. "id" must match ^[a-z0-9][a-z0-9_-]{0,47}$ and MUST NOT be one of these reserved built-in IDs: ${reserved}.
3. Every "layout" field must use one of the exact enum values listed in the schema below. Prefer "chrome": "flat" for smooth scrolling unless frosted glass is explicitly requested.
4. Provide complete, high-contrast, comfortable palettes for BOTH "tokens.light" and "tokens.dark". Every token value must be a single valid CSS value without semicolons or braces.
5. "customCss" is optional; if omitted, omit the field completely. Never use @import or javascript:.

Schema & valid enum values:
\`\`\`json
${schemaSpec}
\`\`\`${baseBlock}`
  }

  const goal = cleanIdea
    ? `期望风格：${cleanIdea}`
    : '期望风格：[在这里填写你想要的风格，例如：温暖米白纸张极简、低饱和日系莫兰迪、复古绿字终端、macOS 备忘录风格等]'
  const baseBlock = baseThemeJson
    ? `\n\n当前主题 JSON 参考（可在此基础上微调，但必须更换一个新的 id）：\n\`\`\`json\n${baseThemeJson}\n\`\`\``
    : ''

  return `请为 wechat2tg WebUI 聊天界面生成一套可直接导入的主题插件 JSON。

${goal}

严格要求：
1. 只输出一个合法的 \`\`\`json 代码块（不要写注释、不要有尾逗号、不要夹杂多余解释）。
2. \`id\` 必须是 1~48 位小写字母/数字/\`-\`/\`_\`，且不能与内置主题重名（禁止使用：${reserved}）。
3. \`layout\` 中的每个字段必须严格从下方 schema 给出的枚举值中二选一/多选一；除非我明确要求毛玻璃，否则优先用 \`"chrome": "flat"\` 以保证滚动流畅。
4. \`tokens.light\` 和 \`tokens.dark\` 都要给出完整、柔和且高可读性的配色（确保气泡文字、时间、选中态都有足够对比度），所有 CSS 变量值不能包含分号或大括号。
5. \`customCss\` 可省略；如不需要请直接不要写该字段。

JSON 结构与合法枚举值：
\`\`\`json
${schemaSpec}
\`\`\`${baseBlock}`
}
