# Web IM（类 Web 微信）现代化 UI 设计与工程规范

本规范定义 `wechat2tg` WebUI 项目的强制视觉设计系统、三栏布局架构与前端工程约束。所有人类与 AI 提交的界面代码必须严格遵守，确保界面在长期迭代中保持克制、现代、高密度、低视觉噪音与高度一致。

---

## 1. 视觉设计系统（OKLch 单色相微染色架构）

### 1.1 单一语义令牌源（严禁硬编码颜色）
- 所有颜色必须定义在全局 CSS（[webui/src/index.css](../webui/src/index.css)）的 OKLch CSS 变量中，通过 `--tint-h`（色相）与 `--tint-c`（极低彩度）统一驱动全部灰阶表面，避免死板的纯黑 `#000` 或纯灰：
  - 表面与中性色：`--background`、`--foreground`、`--card`、`--popover`、`--secondary`、`--muted`、`--muted-foreground`、`--accent`、`--border`、`--input`、`--sidebar`、`--sidebar-accent`、`--sidebar-border`。
  - 品牌与语义状态：`--primary`、`--primary-foreground`、`--destructive`、`--success`、`--warning`、`--info`。
- **绝对禁令**：
  - **严禁**在任何组件中硬编码 hex（`#...`）、`rgb()`、`hsl()` 或原生 Tailwind 调色板类名（如 `bg-blue-500`、`bg-zinc-900`、`text-emerald-400`、`border-gray-700`）。
  - **严禁**在页面/业务组件中手写 `dark:bg-...` / `dark:text-...` 覆写颜色，一律使用语义类名（如 `bg-card`、`bg-sidebar`、`text-muted-foreground`、`bg-primary/15 text-primary`、`bg-success`）。

### 1.2 基础 OKLch Token 模板（`webui/src/index.css`）
```css
:root {
  color-scheme: light;
  --tint-h: 245;
  --tint-c: 0.008;
  --radius: 0.65rem;
  --background: oklch(0.985 var(--tint-c) var(--tint-h));
  --foreground: oklch(0.16 var(--tint-c) var(--tint-h));
  --card: oklch(1 0 0);
  --popover: oklch(1 0 0);
  --sidebar: oklch(0.968 var(--tint-c) var(--tint-h));
  --sidebar-accent: oklch(0.935 calc(var(--tint-c) * 1.6) var(--tint-h));
  --sidebar-border: oklch(0.9 var(--tint-c) var(--tint-h));
  --muted: oklch(0.95 var(--tint-c) var(--tint-h));
  --muted-foreground: oklch(0.5 var(--tint-c) var(--tint-h));
  --border: oklch(0.905 var(--tint-c) var(--tint-h));
  --primary: oklch(0.56 0.175 245);
  --primary-foreground: oklch(0.985 0.004 245);
  --success: oklch(0.56 0.155 152);
  --warning: oklch(0.64 0.155 68);
  --destructive: oklch(0.58 0.22 25);
  --info: oklch(0.58 0.15 240);
}

.dark {
  color-scheme: dark;
  --tint-h: 248;
  --tint-c: 0.011;
  --background: oklch(0.148 var(--tint-c) var(--tint-h));
  --foreground: oklch(0.955 0.006 var(--tint-h));
  --card: oklch(0.186 var(--tint-c) var(--tint-h));
  --popover: oklch(0.202 var(--tint-c) var(--tint-h));
  --sidebar: oklch(0.164 var(--tint-c) var(--tint-h));
  --sidebar-accent: oklch(0.228 calc(var(--tint-c) * 1.5) var(--tint-h));
  --sidebar-border: oklch(1 0 0 / 7.5%);
  --muted: oklch(0.228 var(--tint-c) var(--tint-h));
  --muted-foreground: oklch(0.67 0.01 var(--tint-h));
  --border: oklch(1 0 0 / 8.5%);
  --primary: oklch(0.69 0.165 248);
  --primary-foreground: oklch(0.14 0.01 248);
  --success: oklch(0.7 0.165 154);
  --warning: oklch(0.76 0.155 72);
  --destructive: oklch(0.66 0.2 24);
  --info: oklch(0.72 0.14 238);
}
```
- **主题多材质与持久化**：
  - 支持 5 套深色材质（`data-surface`：`carbon` 默认 / `onyx` 曜石 / `slate` 岩板 / `midnight` 午夜蓝 / `graphite` 暖石墨）与 6 套强调色（`data-accent`：`sky` 星际蓝 / `emerald` 微信翡翠绿 / `indigo` 靛紫 / `amber` 琥珀 / `rose` 珊瑚红 / `cyan` 青碧）。
  - 主题、材质、强调色统一持久化在 `localStorage`，并在 [webui/index.html](../webui/index.html) `<head>` 内联脚本同步写入 `<html>` 属性，确保首屏零闪烁（Zero FOUC）。

### 1.3 层次感与克制的氛围
- 聊天主舞台顶部叠加一层极柔和的径向氛围微光（`radial-gradient` 混合 `color-mix(in oklch, var(--primary) 16%, transparent)`），增强空间呼吸感但不干扰文字阅读。
- **表面层级（从低到高）**：
  1. 最左图标轨：`bg-sidebar`
  2. 中间会话列表栏：`bg-sidebar/60` 或 `bg-background`
  3. 右侧聊天主舞台：`bg-background` + 顶部毛玻璃栏（`bg-card/80 backdrop-blur-md`）
  4. 气泡 / 卡片 / 悬浮输入框：`rounded-2xl bg-card/90 shadow-xs ring-1 ring-border/80`
  5. 卡片内子元素（引用消息、文件卡片、群公告）：`rounded-xl border border-border/70 bg-background/45`

---

## 2. Web 微信三栏布局架构（Desktop & Mobile）

### 2.1 桌面端三栏骨架（`h-dvh overflow-hidden flex`）
1. **左一：极窄功能轨（`w-16 shrink-0 border-r border-sidebar-border bg-sidebar`）**
   - 顶部：用户头像（`size-10 rounded-2xl` + 右下角在线状态绿点 `bg-success ring-2 ring-sidebar`）；
   - 中部：核心导航图标按钮（聊天、通讯录、消息通知、设置），选中态用 `bg-primary/15 text-primary ring-1 ring-primary/25 rounded-xl`，右上角用胶囊数字角标显示总未读数；
   - 底部：紧凑工具坞（`⌘K` 全局搜索、明暗切换、OKLch 材质调色盘弹窗、设置、退出）。

2. **左二：会话列表栏（`w-72 lg:w-80 shrink-0 border-r border-border/80 flex flex-col min-h-0`）**
   - 顶部固定栏：全宽 **`⌘K` 搜索触发条**（`rounded-xl border border-border/75 bg-background/50` + 右侧 `⌘K` 键帽）+ 右侧 `+` 发起群聊按钮；
   - 次行紧凑筛选胶囊（`全部` | `未读` | `群聊` | `联系人`）；
   - 滚动会话列表（`flex-1 min-h-0 overflow-y-auto p-2 flex flex-col gap-1`）：
     - 单条会话为 `rounded-xl px-2.5 py-2.5`：左侧 `size-10 rounded-xl` 头像；
     - 第一行：会话名（`text-sm font-medium truncate`）+ 右侧时间（`text-[11px] text-muted-foreground tabular-nums`）；
     - 第二行：最后消息摘要（`text-xs text-muted-foreground truncate`）+ 右侧未读数胶囊（`bg-primary text-primary-foreground tabular-nums`）；
     - 选中态：`bg-primary/14 ring-1 ring-primary/20`。

3. **右侧：聊天主舞台（`flex-1 min-w-0 flex flex-col relative`）**
   - **顶部毛玻璃会话头（`h-14 shrink-0 border-b border-border/75 bg-card/75 backdrop-blur-md px-5`）**：
     - 左侧：会话名称 + 在线状态 / 群人数（`tabular-nums`）；
     - 右侧：聊天记录搜索、打开右侧信息抽屉（`PanelRight`）。
   - **消息时间轴（`flex-1 min-h-0 overflow-y-auto px-5 py-4 flex flex-col gap-3`）**：
     - 时间分段胶囊居中显示（`rounded-full bg-card/80 border border-border/70 px-3 py-0.5 text-[11px] text-muted-foreground tabular-nums`）；
     - 同一人 2 分钟内连续消息自动折叠头像与昵称，缩短间距（`gap-1`），提升阅读密度；
     - **消息气泡质感（深色模式低刺眼原则）**：
       - 对方气泡：`rounded-2xl rounded-tl-md bg-card/95 px-3.5 py-2.5 text-sm leading-relaxed ring-1 ring-border/80`；
       - 我方气泡：`rounded-2xl rounded-tr-md bg-primary/16 text-foreground px-3.5 py-2.5 text-sm leading-relaxed ring-1 ring-primary/28`；
       - 引用回复块：左侧 `border-l-2 border-primary/60 pl-2.5 text-xs text-muted-foreground`；
       - 图片/视频/文件消息：统一 `rounded-xl overflow-hidden ring-1 ring-border/70`，文件卡片配着色圆角图标 + 文件名 + `tabular-nums` 体积；
       - 悬停气泡时在侧边浮现轻量化操作条（回复 / 撤回 / 同步）。
   - **底部悬浮圆角输入坞（`shrink-0 px-4 pb-4 pt-2`）**：
     - 整体包裹在 `rounded-2xl border border-border/80 bg-card/90 shadow-xs backdrop-blur-sm` 内；
     - 顶行轻工具栏：表情、文件/图片、`@` 成员、引用回复预览条（可关闭）；
     - 中间自适应多行输入框（透明无内边框）；
     - 底行右侧：`Enter 发送 · Shift+Enter 换行` 微字提示 + `rounded-xl` 发送按钮。

4. **可选最右：会话信息抽屉（`w-72 border-l border-border/80 bg-sidebar/70`，可折叠）**
   - 群成员头像网格、群公告、群名称/备注管理入口、联系人详情与快捷操作。

### 2.2 移动端响应式（`< md`）
- 列表页与聊天页采用单栏切换（点会话进入全屏聊天舞台，左上角返回按钮回会话列表）；
- 列表页底部配 4-Tab 固定导航栏（`聊天` / `通讯录` / `搜索` / `设置`，带安全区适配 `pb-[max(0.5rem,env(safe-area-inset-bottom))]`）；
- 聊天页底部输入框自动避让虚拟键盘与底部安全区。

---

## 3. 交互与全局命令面板（`⌘K`）
- 随时按 `⌘K` / `Ctrl+K` 唤出全局命令面板 `Dialog`：
  - 实时模糊搜索联系人、群聊；
  - 支持快捷动作（新建群聊、切换明暗主题、切换深色材质与强调色、跳转设置）。

---

## 4. 组件与 Tailwind 工程纪律
- **组件库**：使用 shadcn/ui + Lucide 图标（唯一图标库，不混用其他图标集）；按钮内图标遵循内置 `data-icon` 约束。
- **间距与排版**：
  - 全部使用 `flex` / `grid` + `gap-*`，**严禁**使用 `space-y-*` / `space-x-*`。
  - 正方形元素统一用 `size-*`（如 `size-8`、`size-10`），不用 `w-* h-*`。
  - 所有未读数、时间、文件体积、群人数一律加 `tabular-nums` 防止数字抖动。
  - 单行省略统一用 `truncate`。
  - 条件类名统一用 `cn()` 合并。
- **弹层与滚动安全**：
  - 所有 `Dialog` / `Sheet` 必须含 `DialogTitle`（可 `sr-only`）；
  - 不在弹层上手动写 `z-index`；
  - 滚动容器必须保持 Flex 链路上 `min-h-0 flex-1`，防止长消息列表撑破视口或遮挡底部输入框；
  - 万级消息记录与大群列表必须做虚拟滚动或分页向上加载（Sticky-to-bottom + 新消息未读回底悬浮胶囊）。
