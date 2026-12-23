import {useRef, useState} from 'react'
import {ChevronDown, ChevronUp, Download, LayoutGrid, Monitor, Palette, RotateCcw, Trash2, Upload} from 'lucide-react'
import {CfArt, CfCheck, CfMoon, CfSun} from '@/components/campfire-icons'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import type {ThemeSystem} from '@/lib/theme-system'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

function LayoutOptionRow<V extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string
  value: V
  options: Array<{value: V; label: string}>
  onChange: (next: V) => void
}) {
  return (
    <div className="flex items-center justify-between gap-2">
      <span className="shrink-0 text-[11.5px] text-muted-foreground">{label}</span>
      <div className="flex flex-wrap items-center justify-end gap-1">
        {options.map(opt => {
          const active = opt.value === value
          return (
            <button
              key={String(opt.value)}
              type="button"
              onClick={() => onChange(opt.value)}
              className={cn(
                'rounded-[6px] border px-2 py-0.5 text-[11px] font-medium transition-colors',
                active
                  ? 'border-primary/50 bg-primary/12 text-primary'
                  : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-foreground',
              )}
            >
              {opt.label}
            </button>
          )
        })}
      </div>
    </div>
  )
}

export function ThemePaletteContent({themeSystem}: {themeSystem: ThemeSystem}) {
  const {t, isEn} = useI18n()
  const {
    theme,
    preference,
    pluginId,
    activePlugin,
    plugins,
    lightSurfaces,
    darkSurfaces,
    bubbleStyles,
    accents,
    surface,
    lightSurface,
    bubbleStyle,
    accent,
    layout,
    hasLayoutOverride,
    setPreference,
    setPlugin,
    setSurface,
    setLightSurface,
    setBubbleStyle,
    setAccent,
    setLayoutOption,
    resetLayout,
    importPluginJson,
    removeCustomPlugin,
    exportActivePluginJson,
  } = themeSystem
  const isDark = theme === 'dark'
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const [feedback, setFeedback] = useState<{tone: 'ok' | 'err'; text: string} | null>(null)
  const [layoutExpanded, setLayoutExpanded] = useState(false)
  const [layoutTab, setLayoutTab] = useState<'frame' | 'contacts' | 'chat'>('frame')

  const activeSurfaces = isDark ? darkSurfaces : lightSurfaces
  const activeSurfaceId = isDark ? surface : lightSurface

  const handleImportFile = (file: File | undefined) => {
    if (!file) return
    if (file.size > 128 * 1024) {
      setFeedback({tone: 'err', text: t('主题 JSON 文件不能超过 128 KB。', 'Theme JSON file cannot exceed 128 KB.')})
      return
    }
    const reader = new FileReader()
    reader.onload = () => {
      const raw = typeof reader.result === 'string' ? reader.result : ''
      const res = importPluginJson(raw)
      if (res.ok) {
        setFeedback({
          tone: 'ok',
          text: res.replaced
            ? t('已更新并启用自定义主题「{name}」。', 'Updated and activated "{name}".', {
                name: isEn ? res.plugin.name.en : res.plugin.name.zh,
              })
            : t('已导入并启用主题「{name}」。', 'Imported and activated "{name}".', {
                name: isEn ? res.plugin.name.en : res.plugin.name.zh,
              }),
        })
      } else {
        const msgMap: Record<typeof res.reason, string> = {
          invalidJson: t('不是合法的 JSON 文件。', 'Invalid JSON format.'),
          invalidId: t('主题 id 需为小写字母、数字、- 或 _（1-48 位）。', 'Theme id must be 1–48 lowercase letters, digits, - or _.'),
          missingTokens: t('缺少有效的 CSS 变量（tokens.light / tokens.dark）。', 'Missing valid CSS tokens in tokens.light / tokens.dark.'),
          unsafeCss: t('customCss 包含不安全的 CSS 指令，已拒绝导入。', 'Rejected unsafe directives in customCss.'),
          builtinConflict: t('主题 id 与内置主题重名，请更换 id 后重试。', 'Theme id conflicts with a built-in theme; choose another id.'),
        }
        setFeedback({tone: 'err', text: msgMap[res.reason]})
      }
    }
    reader.readAsText(file)
  }

  const handleExport = () => {
    const json = exportActivePluginJson()
    const blob = new Blob([json], {type: 'application/json;charset=utf-8'})
    const url = URL.createObjectURL(blob)
    const link = document.createElement('a')
    link.href = url
    link.download = `${activePlugin.id}.theme.json`
    document.body.appendChild(link)
    link.click()
    link.remove()
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
    setFeedback({
      tone: 'ok',
      text: t('已导出「{name}」模板，修改后可直接导入为自定义主题。', 'Exported "{name}" template; edit and re-import as your own theme.', {
        name: isEn ? activePlugin.name.en : activePlugin.name.zh,
      }),
    })
  }

  return (
    <div className="flex flex-col gap-4">
      {/* Live compact chat preview reflecting active plugin, layout, bubble pointer/tail, wallpaper & accent */}
      <div
        className="flex flex-col gap-1.5 overflow-hidden rounded-[12px] border border-border px-4 py-3"
        style={{
          background:
            layout.chrome === 'frosted' || layout.chatWallpaper === 'aurora'
              ? 'var(--cf-ambient-bg, var(--cf-bg-canvas))'
              : 'var(--cf-bg-canvas)',
        }}
      >
        <div className="flex items-end justify-start gap-1.5">
          <div className="chat-bubble relative max-w-[82%] rounded-[var(--cf-bubble-radius,18px)] rounded-bl-[var(--cf-bubble-tail-radius,3px)] border border-[var(--cf-bubble-in-border)] bg-[var(--cf-bubble-in-bg)] px-3.5 py-[7px] text-[13px] leading-snug text-[color:var(--cf-bubble-in-fg)] shadow-[0_1px_1.5px_rgb(0_0_0_/_4%)]">
            <span>{t('这个主题和布局插件很顺手', 'This theme + layout plugin feels great')}</span>
            {layout.timestampStyle === 'inline' && (
              <>
                <span aria-hidden="true" className="inline-block w-[2.85rem] select-none">&nbsp;</span>
                <span className="pointer-events-none absolute right-3 bottom-[7px] text-[10.5px] leading-none tabular-nums text-[color:var(--cf-bubble-in-meta)]">16:12</span>
              </>
            )}
            {layout.bubbleShape === 'tail' && (
              <svg aria-hidden="true" viewBox="0 0 11 16" fill="none" className="pointer-events-none absolute -bottom-[1px] -left-[8px] h-[16px] w-[11px]">
                <path fill="var(--cf-bubble-in-bg)" d="M 7.5 0 L 11 0 L 11 15.5 L 1.6 15.5 C 0.8 15.5 0.6 14.8 1.2 14.3 C 4.6 12.1 7.5 8.1 7.5 2.5 Z" />
                <path stroke="var(--cf-bubble-in-border)" strokeWidth="1" strokeLinecap="round" strokeLinejoin="round" d="M 7.5 0 L 7.5 2.5 C 7.5 8.1 4.6 12.1 1.2 14.3 C 0.6 14.8 0.8 15.5 1.6 15.5 L 11 15.5" />
              </svg>
            )}
            {layout.bubbleShape === 'pointer' && (
              <svg aria-hidden="true" viewBox="0 0 7 12" fill="none" className="pointer-events-none absolute top-[10px] -left-[6px] h-[12px] w-[7px]">
                <path fill="var(--cf-bubble-in-bg)" d="M 7 0 L 1 6 L 7 12 Z" />
                <path stroke="var(--cf-bubble-in-border)" strokeWidth="1" strokeLinejoin="round" d="M 7 0.5 L 1 6 L 7 11.5" />
              </svg>
            )}
          </div>
          {layout.timestampStyle === 'outside' && (
            <span className="pb-0.5 text-[10.5px] leading-none tabular-nums text-muted-foreground">16:12</span>
          )}
        </div>
        <div className={cn('flex items-end gap-1.5', layout.messageLayout === 'stream' ? 'justify-start' : 'justify-end')}>
          {layout.timestampStyle === 'outside' && layout.messageLayout !== 'stream' && (
            <span className="pb-0.5 text-[10.5px] leading-none tabular-nums text-muted-foreground">16:13</span>
          )}
          <div
            className="chat-bubble relative max-w-[82%] rounded-[var(--cf-bubble-radius,18px)] rounded-br-[var(--cf-bubble-tail-radius,3px)] border border-[var(--cf-bubble-out-border)] bg-[var(--cf-bubble-out-bg)] px-3.5 py-[7px] text-[13px] leading-snug text-[color:var(--cf-bubble-out-fg)] shadow-[0_1px_1.5px_rgb(0_0_0_/_4%)]"
            style={{backgroundImage: 'var(--cf-bubble-out-gradient, none)'}}
          >
            <span>{t('联系人、气泡、输入栏与框架均可随插件切换', 'Contacts, bubbles, composer & frame switch together')}</span>
            {layout.timestampStyle === 'inline' && (
              <>
                <span aria-hidden="true" className="inline-block w-[2.85rem] select-none">&nbsp;</span>
                <span className="pointer-events-none absolute right-3 bottom-[7px] text-[10.5px] leading-none tabular-nums text-[color:var(--cf-bubble-out-meta)]">16:13</span>
              </>
            )}
            {layout.bubbleShape === 'tail' && layout.messageLayout !== 'stream' && (
              <svg aria-hidden="true" viewBox="0 0 11 16" fill="none" className="pointer-events-none absolute -bottom-[1px] -right-[8px] h-[16px] w-[11px] -scale-x-100">
                <path fill="var(--cf-bubble-out-bg)" d="M 7.5 0 L 11 0 L 11 15.5 L 1.6 15.5 C 0.8 15.5 0.6 14.8 1.2 14.3 C 4.6 12.1 7.5 8.1 7.5 2.5 Z" />
                <path stroke="var(--cf-bubble-out-border)" strokeWidth="1" strokeLinecap="round" strokeLinejoin="round" d="M 7.5 0 L 7.5 2.5 C 7.5 8.1 4.6 12.1 1.2 14.3 C 0.6 14.8 0.8 15.5 1.6 15.5 L 11 15.5" />
              </svg>
            )}
            {layout.bubbleShape === 'pointer' && layout.messageLayout !== 'stream' && (
              <svg aria-hidden="true" viewBox="0 0 7 12" fill="none" className="pointer-events-none absolute top-[10px] -right-[6px] h-[12px] w-[7px] -scale-x-100">
                <path fill="var(--cf-bubble-out-bg)" d="M 7 0 L 1 6 L 7 12 Z" />
                <path stroke="var(--cf-bubble-out-border)" strokeWidth="1" strokeLinejoin="round" d="M 7 0.5 L 1 6 L 7 11.5" />
              </svg>
            )}
          </div>
          {layout.timestampStyle === 'outside' && layout.messageLayout === 'stream' && (
            <span className="pb-0.5 text-[10.5px] leading-none tabular-nums text-muted-foreground">16:13</span>
          )}
        </div>
      </div>

      {/* Theme Plugin Picker + Import / Export */}
      <div className="flex flex-col gap-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <Palette className="size-3.5" />
            {t('主题插件', 'Theme Plugins')}
          </span>
          <div className="flex items-center gap-1">
            <input
              ref={fileInputRef}
              type="file"
              accept=".json,application/json"
              className="hidden"
              onChange={e => {
                handleImportFile(e.target.files?.[0])
                e.target.value = ''
              }}
            />
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-6 rounded-md px-2 text-[11px]"
              onClick={() => fileInputRef.current?.click()}
            >
              <Upload data-icon="inline-start" className="size-3" />
              {t('导入 JSON', 'Import')}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-6 rounded-md px-2 text-[11px]"
              onClick={handleExport}
            >
              <Download data-icon="inline-start" className="size-3" />
              {t('导出模板', 'Export')}
            </Button>
          </div>
        </div>

        <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
          {plugins.map(plugin => {
            const active = plugin.id === pluginId
            const canvasColor = isDark ? plugin.preview.canvasDark : plugin.preview.canvasLight
            const bubbleOutColor = isDark
              ? (plugin.preview.bubbleOutDark || plugin.preview.accent)
              : (plugin.preview.bubbleOutLight || plugin.preview.accent)
            return (
              <div
                key={plugin.id}
                role="button"
                tabIndex={0}
                onClick={() => {
                  setPlugin(plugin.id)
                  setFeedback(null)
                }}
                onKeyDown={e => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    setPlugin(plugin.id)
                    setFeedback(null)
                  }
                }}
                className={cn(
                  'flex cursor-pointer items-center gap-2.5 rounded-[10px] border px-3 py-2 text-left transition-colors',
                  active
                    ? 'border-primary/50 bg-primary/10'
                    : 'border-border bg-background hover:bg-accent',
                )}
              >
                {/* 3-tone mini swatch preview */}
                <span
                  aria-hidden="true"
                  className="relative flex size-7 shrink-0 items-center justify-center overflow-hidden rounded-lg border border-border/80"
                  style={{background: canvasColor}}
                >
                  <span
                    className="size-3.5 rounded-full ring-2 ring-background/80"
                    style={{background: bubbleOutColor}}
                  />
                  <span
                    className="absolute right-0.5 bottom-0.5 size-2 rounded-full"
                    style={{background: plugin.preview.accent}}
                  />
                </span>
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="flex items-center gap-1.5">
                    <span className="truncate text-xs font-medium text-foreground">
                      {isEn ? plugin.name.en : plugin.name.zh}
                    </span>
                    {plugin.source === 'custom' && (
                      <Badge variant="secondary" className="h-4 px-1 text-[9px]">
                        {t('自定义', 'Custom')}
                      </Badge>
                    )}
                  </span>
                  <span className="truncate text-[10.5px] text-muted-foreground">
                    {isEn ? plugin.description.en : plugin.description.zh}
                  </span>
                </span>
                {plugin.source === 'custom' ? (
                  <button
                    type="button"
                    aria-label={t('删除自定义主题', 'Remove custom theme')}
                    title={t('删除自定义主题', 'Remove custom theme')}
                    onClick={e => {
                      e.stopPropagation()
                      removeCustomPlugin(plugin.id)
                      setFeedback(null)
                    }}
                    className="rounded p-1 text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
                  >
                    <Trash2 className="size-3.5" />
                  </button>
                ) : active ? (
                  <CfCheck className="size-3.5 shrink-0 text-primary" />
                ) : null}
              </div>
            )
          })}
        </div>

        {feedback && (
          <Alert variant={feedback.tone === 'err' ? 'destructive' : 'default'} className="py-2">
            <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
          </Alert>
        )}
      </div>

      {/* Layout & Structure Overrides (declared by ThemePlugin.layout, mix-and-matchable by user) */}
      <div className="flex flex-col gap-2 rounded-[10px] border border-border bg-muted/25 px-3 py-2.5">
        <div className="flex items-center justify-between gap-2">
          <button
            type="button"
            onClick={() => setLayoutExpanded(v => !v)}
            className="flex flex-1 items-center gap-1.5 text-left text-xs font-medium text-foreground"
          >
            <LayoutGrid className="size-3.5 text-muted-foreground" />
            <span>{t('布局与形态微调', 'Layout & Structure')}</span>
            {hasLayoutOverride && (
              <Badge variant="secondary" className="h-4 px-1 text-[9.5px]">
                {t('已自定义', 'Custom')}
              </Badge>
            )}
            <span className="ml-auto text-muted-foreground">
              {layoutExpanded ? <ChevronUp className="size-3.5" /> : <ChevronDown className="size-3.5" />}
            </span>
          </button>
          {hasLayoutOverride && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-6 rounded-md px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
              onClick={resetLayout}
            >
              <RotateCcw data-icon="inline-start" className="size-3" />
              {t('恢复默认', 'Reset')}
            </Button>
          )}
        </div>
        {!layoutExpanded && (
          <p className="text-[11px] text-muted-foreground">
            {[
              layout.navigation === 'sidebar' ? t('2栏极简', '2-Col') : layout.navigation === 'top' ? t('顶部导航', 'Top Nav') : t('3栏侧轨', '3-Col Rail'),
              layout.frameStyle === 'floating' ? t('悬浮卡片', 'Floating Cards') : t('贴边全屏', 'Edge'),
              layout.contactItemStyle === 'minimal' ? t('极简联系人', 'Minimal List') : layout.contactItemStyle === 'compact' ? t('紧凑联系人', 'Compact List') : t('大卡片联系人', 'Card List'),
              layout.messageLayout === 'stream' ? t('左对齐流式', 'Left Stream') : t('左右气泡', 'Split Bubbles'),
            ].join(' · ')}
          </p>
        )}
        {layoutExpanded && (
          <div className="mt-1 flex flex-col gap-2.5 border-t border-border/60 pt-2">
            <div className="grid grid-cols-3 gap-1 rounded-lg bg-foreground/[0.04] p-0.5">
              {([
                ['frame', t('整体框架', 'Frame')],
                ['contacts', t('联系人列表', 'Contacts')],
                ['chat', t('聊天与消息', 'Chat Box')],
              ] as const).map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  onClick={() => setLayoutTab(key)}
                  className={cn(
                    'rounded-md py-1 text-[11px] font-medium transition-colors',
                    layoutTab === key
                      ? 'bg-background text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground',
                  )}
                >
                  {label}
                </button>
              ))}
            </div>

            {layoutTab === 'frame' && (
              <div className="flex flex-col gap-2">
                <LayoutOptionRow
                  label={t('导航结构', 'Navigation')}
                  value={layout.navigation}
                  options={[
                    {value: 'rail', label: t('3栏侧轨', 'Rail')},
                    {value: 'sidebar', label: t('2栏融合', '2-Col')},
                    {value: 'top', label: t('顶部通栏', 'Top Bar')},
                  ]}
                  onChange={v => setLayoutOption('navigation', v)}
                />
                {layout.navigation === 'rail' && (
                  <LayoutOptionRow
                    label={t('侧轨风格', 'Rail Style')}
                    value={layout.railStyle}
                    options={[
                      {value: 'neutral', label: t('同色浅轨', 'Neutral')},
                      {value: 'tinted', label: t('深色/染色', 'Tinted')},
                    ]}
                    onChange={v => setLayoutOption('railStyle', v)}
                  />
                )}
                <LayoutOptionRow
                  label={t('联系人位置', 'Sidebar Side')}
                  value={layout.sidebarPosition}
                  options={[
                    {value: 'left', label: t('左侧', 'Left')},
                    {value: 'right', label: t('右侧', 'Right')},
                  ]}
                  onChange={v => setLayoutOption('sidebarPosition', v)}
                />
                <LayoutOptionRow
                  label={t('窗口框架', 'Workspace Frame')}
                  value={layout.frameStyle}
                  options={[
                    {value: 'edge', label: t('贴边平铺', 'Edge')},
                    {value: 'floating', label: t('悬浮卡片', 'Floating')},
                  ]}
                  onChange={v => setLayoutOption('frameStyle', v)}
                />
                <LayoutOptionRow
                  label={t('质感层次', 'Surface Chrome')}
                  value={layout.chrome}
                  options={[
                    {value: 'flat', label: t('纯净平面', 'Flat')},
                    {value: 'frosted', label: t('毛玻璃', 'Frosted')},
                  ]}
                  onChange={v => setLayoutOption('chrome', v)}
                />
                <LayoutOptionRow
                  label={t('全局密度', 'Density')}
                  value={layout.density}
                  options={[
                    {value: 'compact', label: t('紧凑', 'Compact')},
                    {value: 'comfortable', label: t('适中', 'Balanced')},
                    {value: 'spacious', label: t('舒展', 'Spacious')},
                  ]}
                  onChange={v => setLayoutOption('density', v)}
                />
              </div>
            )}

            {layoutTab === 'contacts' && (
              <div className="flex flex-col gap-2">
                <LayoutOptionRow
                  label={t('侧栏顶栏', 'Sidebar Header')}
                  value={layout.contactHeaderStyle}
                  options={[
                    {value: 'titled', label: t('大标题', 'Titled')},
                    {value: 'compact', label: t('紧凑搜索', 'Compact')},
                  ]}
                  onChange={v => setLayoutOption('contactHeaderStyle', v)}
                />
                <LayoutOptionRow
                  label={t('会话项样式', 'Contact Row')}
                  value={layout.contactItemStyle}
                  options={[
                    {value: 'card', label: t('丰富卡片', 'Card')},
                    {value: 'compact', label: t('紧凑单行', 'Compact')},
                    {value: 'minimal', label: t('极简清单', 'Minimal')},
                  ]}
                  onChange={v => setLayoutOption('contactItemStyle', v)}
                />
                <LayoutOptionRow
                  label={t('分类筛选栏', 'Filter Bar')}
                  value={layout.contactFilterStyle}
                  options={[
                    {value: 'tabs', label: t('标签页', 'Tabs')},
                    {value: 'pills', label: t('胶囊按钮', 'Pills')},
                    {value: 'hidden', label: t('隐藏', 'Hidden')},
                  ]}
                  onChange={v => setLayoutOption('contactFilterStyle', v)}
                />
                <LayoutOptionRow
                  label={t('头像形状', 'Avatar Shape')}
                  value={layout.avatarShape}
                  options={[
                    {value: 'circle', label: t('圆形', 'Circle')},
                    {value: 'rounded', label: t('圆角', 'Rounded')},
                    {value: 'square', label: t('微圆方正', 'Square')},
                  ]}
                  onChange={v => setLayoutOption('avatarShape', v)}
                />
                <LayoutOptionRow
                  label={t('未读提示', 'Unread Badge')}
                  value={layout.unreadStyle}
                  options={[
                    {value: 'pill', label: t('数字徽标', 'Count')},
                    {value: 'dot', label: t('极简圆点', 'Dot')},
                  ]}
                  onChange={v => setLayoutOption('unreadStyle', v)}
                />
              </div>
            )}

            {layoutTab === 'chat' && (
              <div className="flex flex-col gap-2">
                <LayoutOptionRow
                  label={t('聊天顶栏', 'Chat Header')}
                  value={layout.headerStyle}
                  options={[
                    {value: 'floating', label: t('悬浮胶囊', 'Floating')},
                    {value: 'bar', label: t('经典顶栏', 'Bar')},
                    {value: 'minimal', label: t('精简细栏', 'Minimal')},
                  ]}
                  onChange={v => setLayoutOption('headerStyle', v)}
                />
                <LayoutOptionRow
                  label={t('输入栏布局', 'Composer')}
                  value={layout.composerStyle}
                  options={[
                    {value: 'floating', label: t('悬浮胶囊', 'Pill')},
                    {value: 'bar', label: t('贴底通栏', 'Bar')},
                    {value: 'panel', label: t('多行面板', 'Panel')},
                    {value: 'card', label: t('独立卡片', 'Card')},
                  ]}
                  onChange={v => setLayoutOption('composerStyle', v)}
                />
                <LayoutOptionRow
                  label={t('气泡形态', 'Bubble Shape')}
                  value={layout.bubbleShape}
                  options={[
                    {value: 'tail', label: t('弧形尾', 'Tail')},
                    {value: 'pointer', label: t('侧边尖角', 'Pointer')},
                    {value: 'rounded', label: t('圆润', 'Rounded')},
                    {value: 'sharp', label: t('方角', 'Sharp')},
                  ]}
                  onChange={v => setLayoutOption('bubbleShape', v)}
                />
                <LayoutOptionRow
                  label={t('消息排布', 'Message Flow')}
                  value={layout.messageLayout}
                  options={[
                    {value: 'split', label: t('左右分栏', 'Split')},
                    {value: 'stream', label: t('统一左对齐', 'Left Stream')},
                  ]}
                  onChange={v => setLayoutOption('messageLayout', v)}
                />
                <LayoutOptionRow
                  label={t('头像显示', 'Avatars')}
                  value={layout.avatarVisibility}
                  options={[
                    {value: 'both', label: t('双方', 'Both')},
                    {value: 'incoming', label: t('仅对方', 'Incoming')},
                    {value: 'none', label: t('隐藏', 'Hidden')},
                  ]}
                  onChange={v => setLayoutOption('avatarVisibility', v)}
                />
                <LayoutOptionRow
                  label={t('头像对齐', 'Avatar Align')}
                  value={layout.avatarPosition}
                  options={[
                    {value: 'bottom', label: t('贴底', 'Bottom')},
                    {value: 'top', label: t('顶部对齐', 'Top')},
                  ]}
                  onChange={v => setLayoutOption('avatarPosition', v)}
                />
                <LayoutOptionRow
                  label={t('时间位置', 'Timestamp')}
                  value={layout.timestampStyle}
                  options={[
                    {value: 'inline', label: t('气泡内嵌', 'Inline')},
                    {value: 'outside', label: t('气泡外侧', 'Outside')},
                    {value: 'hover', label: t('悬停显示', 'Hover')},
                  ]}
                  onChange={v => setLayoutOption('timestampStyle', v)}
                />
                <LayoutOptionRow
                  label={t('日期分隔', 'Date Divider')}
                  value={layout.dayDividerStyle}
                  options={[
                    {value: 'line', label: t('细线', 'Line')},
                    {value: 'pill', label: t('悬浮胶囊', 'Pill')},
                    {value: 'plain', label: t('极简标签', 'Plain')},
                  ]}
                  onChange={v => setLayoutOption('dayDividerStyle', v)}
                />
                <LayoutOptionRow
                  label={t('对话背景', 'Wallpaper')}
                  value={layout.chatWallpaper}
                  options={[
                    {value: 'none', label: t('纯色', 'None')},
                    {value: 'dots', label: t('微点阵', 'Dots')},
                    {value: 'pattern', label: t('细斜纹', 'Pattern')},
                    {value: 'aurora', label: t('柔光', 'Aurora')},
                  ]}
                  onChange={v => setLayoutOption('chatWallpaper', v)}
                />
                <LayoutOptionRow
                  label={t('消息宽度', 'Timeline')}
                  value={layout.timelineWidth}
                  options={[
                    {value: 'full', label: t('铺满画布', 'Full')},
                    {value: 'centered', label: t('居中阅读', 'Centered')},
                  ]}
                  onChange={v => setLayoutOption('timelineWidth', v)}
                />
              </div>
            )}
          </div>
        )}
      </div>

      {/* Color Mode */}
      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">{t('外观模式', 'Color Mode')}</span>
        <div className="grid grid-cols-3 gap-2">
          <button
            type="button"
            onClick={e => setPreference('light', e)}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-[8px] border px-3 py-2 text-sm font-medium transition-colors',
              preference === 'light'
                ? 'border-primary/45 bg-primary/12 text-primary'
                : 'border-border bg-background text-foreground hover:bg-accent',
            )}
          >
            <CfSun className="size-4" /> {t('浅色', 'Light')}
          </button>
          <button
            type="button"
            onClick={e => setPreference('dark', e)}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-[8px] border px-3 py-2 text-sm font-medium transition-colors',
              preference === 'dark'
                ? 'border-primary/45 bg-primary/12 text-primary'
                : 'border-border bg-background text-foreground hover:bg-accent',
            )}
          >
            <CfMoon className="size-4" /> {t('深色', 'Dark')}
          </button>
          <button
            type="button"
            onClick={e => setPreference('system', e)}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-[8px] border px-3 py-2 text-sm font-medium transition-colors',
              preference === 'system'
                ? 'border-primary/45 bg-primary/12 text-primary'
                : 'border-border bg-background text-foreground hover:bg-accent',
            )}
          >
            <Monitor className="size-4" /> {t('跟随系统', 'System')}
          </button>
        </div>
      </div>

      {/* Surface Materials (declared by active theme plugin) */}
      {activeSurfaces.length > 0 && (
        <div className="flex flex-col gap-2">
          <span className="text-xs font-medium text-muted-foreground">
            {isDark ? t('深色画布材质', 'Dark Surface') : t('浅色画布材质', 'Light Surface')}
          </span>
          <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
            {activeSurfaces.map(option => {
              const active = activeSurfaceId === option.id
              return (
                <button
                  key={option.id}
                  type="button"
                  onClick={() => (isDark ? setSurface(option.id) : setLightSurface(option.id))}
                  className={cn(
                    'flex items-center gap-2.5 rounded-[8px] border px-3 py-2 text-left transition-colors',
                    active
                      ? 'border-primary/45 bg-primary/12'
                      : 'border-border bg-background hover:bg-accent',
                  )}
                >
                  <span
                    className="size-5 shrink-0 rounded-full ring-1 ring-border"
                    style={{background: option.swatch}}
                  />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-xs font-medium text-foreground">
                      {isEn ? option.label.en : option.label.zh}
                    </span>
                    {option.hint && (
                      <span className="truncate text-[11px] text-muted-foreground">
                        {isEn ? option.hint.en : option.hint.zh}
                      </span>
                    )}
                  </span>
                  {active && <CfCheck className="size-3.5 shrink-0 text-primary" />}
                </button>
              )
            })}
          </div>
        </div>
      )}

      {/* Bubble Styles */}
      {bubbleStyles.length > 0 && (
        <div className="flex flex-col gap-2">
          <span className="text-xs font-medium text-muted-foreground">{t('聊天气泡风格', 'Bubble Style')}</span>
          <div className={cn('grid gap-2', bubbleStyles.length === 2 ? 'grid-cols-2' : 'grid-cols-3')}>
            {bubbleStyles.map(option => {
              const active = bubbleStyle === option.id
              return (
                <button
                  key={option.id}
                  type="button"
                  onClick={() => setBubbleStyle(option.id)}
                  className={cn(
                    'flex flex-col items-start gap-0.5 rounded-[8px] border px-2.5 py-2 text-left transition-colors',
                    active
                      ? 'border-primary/45 bg-primary/12 text-primary'
                      : 'border-border bg-background text-foreground hover:bg-accent',
                  )}
                >
                  <span className="text-xs font-medium">{isEn ? option.label.en : option.label.zh}</span>
                  {option.hint && (
                    <span className="line-clamp-1 text-[10.5px] text-muted-foreground">
                      {isEn ? option.hint.en : option.hint.zh}
                    </span>
                  )}
                </button>
              )
            })}
          </div>
        </div>
      )}

      {/* Accent Colors */}
      {accents.length > 0 && (
        <div className="flex flex-col gap-2">
          <span className="text-xs font-medium text-muted-foreground">{t('强调色', 'Accent Color')}</span>
          <div className="grid grid-cols-3 gap-2">
            {accents.map(option => {
              const active = accent === option.id
              return (
                <button
                  key={option.id}
                  type="button"
                  onClick={() => setAccent(option.id)}
                  className={cn(
                    'flex items-center gap-2 rounded-[8px] border px-2.5 py-2 text-xs font-medium transition-colors',
                    active
                      ? 'border-primary/45 bg-primary/12 text-primary'
                      : 'border-border bg-background text-foreground hover:bg-accent',
                  )}
                >
                  <span className="size-3.5 shrink-0 rounded-full" style={{background: option.swatch}} />
                  <span className="truncate">{isEn ? option.label.en : option.label.zh}</span>
                </button>
              )
            })}
          </div>
        </div>
      )}
    </div>
  )
}

export function ThemePaletteDialog({
  themeSystem,
  open,
  onOpenChange,
  trigger = true,
}: {
  themeSystem: ThemeSystem
  open?: boolean
  onOpenChange?: (open: boolean) => void
  trigger?: boolean
}) {
  const {t} = useI18n()
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {trigger && (
        <DialogTrigger asChild>
          <Button
            variant="ghost"
            size="icon"
            aria-label={t('主题与调色盘', 'Themes & Palette')}
            title={t('主题与调色盘', 'Themes & Palette')}
            className="size-10 rounded-[12px] text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <CfArt className="size-[19px]" />
          </Button>
        </DialogTrigger>
      )}
      <DialogContent className="wx-scroll max-h-[88dvh] max-w-lg overflow-y-auto rounded-[12px] border-border bg-popover shadow-sm">
        <DialogHeader>
          <DialogTitle>{t('主题插件与调色盘', 'Theme Plugins & Palette')}</DialogTitle>
          <DialogDescription className="sr-only">
            {t('切换或导入主题插件，并调整外观模式、画布材质、气泡风格与强调色', 'Switch or import theme plugins and customize mode, surface, bubbles, and accent')}
          </DialogDescription>
        </DialogHeader>
        <ThemePaletteContent themeSystem={themeSystem} />
      </DialogContent>
    </Dialog>
  )
}
