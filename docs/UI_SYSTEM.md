# Qwitch 界面系统与动效约定

> 本文是前端实现的**约定**，不是灵感板。设计 token 与通用基元的真源是
> `src/styles/base.css`（主窗口专属基元在 `src/styles/main.css`，入口 `src/index.css`）；
> 托盘 / 胶囊窗口分别走 `src/tray.css` / `src/capsule.css`，只加载各自依赖树的样式。
> 动效约定的真源是 `src/components/ui/gsap.ts`；本文解释「为什么是这样」，
> 以及**哪些东西不能再改回去**。

---

## 一、为什么需要这份文档

2026-12 这一轮改造前，Qwitch 在 macOS 上顺滑、在 Windows 上明显卡顿。
代码审查后确认：**不是业务逻辑的问题，而是若干「视觉上几乎看不见、GPU 上却很贵」的写法**。

| 现象 | 根因 | 代价 |
|---|---|---|
| 滚动时掉帧 | 吸顶条用了 `backdrop-filter`（底色 90% 不透明，模糊几乎不可见） | 每个滚动帧重新回读背景 + 高斯模糊 |
| 切换视图卡一下 | 退场动画用了 `filter: blur()` | 整棵子树被迫进入独立渲染面并逐帧重新栅格化 |
| 侧栏折叠发涩 | 折叠的是布局列宽本身 | 每帧整棵主区重排（且台账用容器查询，列会跟着增减） |
| 进度条推进发涩 | 动画了 `width` | 每帧布局重排 |

macOS 用 WKWebView，`backdrop-filter` 走 Metal/CoreAnimation 且有 backdrop 缓存；
Windows 用 WebView2 + DWM 合成，且在 125%/150% 缩放下模糊半径按设备像素放大
（成本 ×1.56 / ×2.25）。**同样一份代码，Windows 明显更贵。**

---

## 二、界面基调

- **定位**：Local-first「精密仪表盘」。克制、精准、本地可控。
- **色板**：zinc 冷灰中性阶 + emerald→teal 品牌色（`--color-brand-*`）。
  品牌色是唯一强调色，不引入第二色相。
- **层级**：靠「留白 + 字重 + 阴影」表达，不靠层层描边。
- **暗色**：`--surface-canvas` / `--surface-sidebar` / `--surface-card` / `--surface-elevated`
  四个表面 token 是唯一真源；**不要在组件里硬编码 `#f4f6f8` / `#0b0c0f` 这类值**
  （此前吸顶条与画布差 2~3 个 RGB 值，交界处出现肉眼可见的色差缝）。
- **图表色**与**语义色**严格分离：图表只从 `--color-viz-*` 取，只表达「数据类别」；
  语义色只从 `.tone-*` / `.badge-*` / `.dot-*` 取，表达「好 / 坏 / 警告」。
  同一个绿色在两套命名空间里各说各话，是这套系统最早要根治的老毛病。

## 三、字号 / 圆角 / 时长刻度

全部收敛在 `src/styles/base.css` 的 `@theme` 段，**不要在组件里随手写 `text-[13px]`**。

| 刻度 | 值 | 用途 |
|---|---|---|
| `--text-page` | 1.125rem | 页面主数值 |
| `--text-section` | 0.875rem | 区块标题（`.section-title`） |
| `--text-body` | 0.8125rem | 正文 / 卡片标题（`.card-title`） |
| `--text-meta` | 0.75rem | 辅助说明（`.hint-text`） |
| `--text-label-xs` | 0.6875rem | 徽标 / 芯片 / 分组眉题（`.eyebrow`） |

圆角：`--radius-card` 12px（卡片）· `--radius-panel` 16px（大面板）·
`--radius-control` 10px（控件）· `--radius-inner` 8px（内嵌）· `--radius-pill` 全圆。

时长：`--duration-fast` 120ms · `--duration-base` 200ms · `--duration-slow` 320ms ·
`--duration-scene` 420ms。**单次交互的总时长不超过 420ms。**

---

## 四、品牌形态语言：错位互锁（Offset Interlock）

Qwitch 的图腾是「双瓣错位互锁」——深炭黑主弧 + 翡翠绿 45° 错位尖角半体
（见 `docs/BRAND_IDENTITY.md`）。我们把其中的 **45° 错位切口** 提炼成可复用的 UI 语法。

| 基元 | 形态 | 语义落点 |
|---|---|---|
| `.qwt-cut-tr` | 右上角 45° 切口（尺寸自适应 `min(9px, 30%)`） | 选中态、切换目标 |
| `.qwt-cut-bl` | 左下角 45° 切口（与上一者互为「互锁」的一对） | 与 `.qwt-cut-tr` 配对出现 |
| `.qwt-node` | 冷瓷白底座 + 深炭黑字形 + 右下翡翠 45° 楔形（直接取自图腾构造） | 拓扑里的节点；尺寸档位 `.qwt-node-sm/-lg`，语义态 `data-tone="danger/warn/brand"` |
| `.nav-item-active::before` | 4px 宽的错位楔形色条 | 侧栏当前项 |

`.qwt-node` 在浅色下是**白底 + 深色字形**（不是实心黑圆）——实心黑圆在浅色界面里
过重且丢掉「节点」的意味；这正是图腾本身的构造：冷瓷白底座 + 深炭黑主弧 + 翡翠错位尖角。

**使用纪律**：错位切口只在语义上真正成立的位置使用——互锁 / 切换 / 连接 / 选中。
不要每张卡都切一个角，那会退化成装饰噪音。一个界面里允许一次「品牌赌注」，
其余保持安静精确。

**成本约束**：错位切口一律用 `clip-path`（一次裁剪，不新增合成层），
**绝不**用 `filter` 或 `backdrop-filter` 实现——那是 Windows 的卡顿重灾区。

---

## 五、动效约定（Qwitch Motion）

真源：`src/components/ui/gsap.ts`。

动效只有三个目标：
1. 让「状态发生了变化」被看见（额度更新、计数变化、视图切换）
2. 让「空间关系」被理解（列表从哪来、抽屉往哪去）
3. 不制造噪音（不做滚动叙事、不做炫技入场）

### 五条硬规则

1. **只动 `transform` 与 `opacity`**，不动 layout 属性（width / height / top / left / padding / margin）。
   进度条要用 `transform: scaleX()` + `transform-origin: left`，不要动画 `width`。
2. **单次交互总时长 ≤ 420ms**，且与 `--duration-*` 刻度对齐。
3. **`prefers-reduced-motion` 下退化为瞬时切换**，但保留状态色变化。
4. **CSS `transition` 只写明确属性**，禁止 `transition-all`。
5. **入场动画结束要交还自然状态**。GSAP 的 `clearProps` 是必要的：`useStaggerEntrance` 清 `"transform,opacity"`，`useViewScene` 只清 `"opacity"`；
   它让 hover 位移（由 `.surface-interactive` 这类类提供）重新生效。
   反过来，CSS `animation` 若用 `fill-mode: both` 会把 `translateY(0)` 永久留在元素上——
   一个非 none 的 transform 会让整棵子树变成 `position: fixed` 元素的包含块，
   台账的批量操作栏会被悄悄改成相对工作台定位。**需要交还时用 `backwards`。**

### 组件分工

- `useViewScene(scope, viewKey)`：主视图**入场**。主仪表盘的 `nav` 状态被全站十几处引用，
  拦截退场会制造「状态已是 B、界面还显示 A」的错位窗口，因此主视图只做入场。
- `useSceneExit(scope)` + `useSceneEnter(scope, deps)`：**局部 tab** 的「先退后进」编排
  （设置页标签栏、引导页步骤、Agent 绑定页子标签）。这些场景组件自己持有状态，
  延迟换内容是安全的。
- `useStaggerEntrance(scope, selector, trigger, { limit })`：列表按序入场。
  **只对前 12 项做 stagger**——长列表整体 stagger 会拖慢首屏并产生大量并发合成层。
- `useCountUp(value, format)`：计量值变化时滚动。只用于「像计量值」的整数。

---

## 六、组件基元速查

`src/styles/base.css` 与 `src/styles/main.css` 的 `@layer components` 段。**优先用基元，不要每处手写一套。**

> 托盘 / 胶囊窗口不加载主窗口样式：新增它们依赖的组件时，要把文件同步加进
> `src/tray.css` / `src/capsule.css` 的 `@source` 列表（`src/styles/windowStyles.test.ts` 会校验覆盖）。

| 基元 | 说明 |
|---|---|
| `.surface-card` | 通用卡片面（1px 描边 + 阴影 + 12px 圆角） |
| `.stat-card` / `.stat-card-interactive` | 指标卡：标题行 → 主数值 → 辅助说明 → 迷你趋势条 |
| `.data-table` / `.data-table-scroll` | 粘性表头 + 行悬停 + 数值列右对齐 |
| `.empty-state` / `.empty-state-icon/title/desc` | 空态三段式 |
| `.chip` / `.chip-outline` / `.chip-active` | 胶囊选择器 |
| `.badge` / `.badge-neutral/brand/success/warn/info` | 徽标 |
| `.dot-success/warn/danger/info/muted` | 状态圆点 |
| `.meter` / `.meter-fill` / `.meter-sm` | 额度水位条（`.meter-fill` 用 `data-tone` 声明告警色） |
| `.nav-item` / `.nav-item-active` / `.nav-item-rail` | 侧栏导航项与折叠图标栏 |
| `.section-title` / `.card-title` / `.hint-text` / `.eyebrow` | 四级排版语义 |
| `.field-input` | 表单输入基元（统一边框、聚焦环、暗色变体） |
| `.segmented-track` / `.slide-indicator` | 分段控件与滑动指示器 |
| `.settings-rows` / `.settings-row` / `.settings-row-danger` / `.settings-card-danger` | 设置型界面的分区行、危险行与危险卡片 |
| `.group-head` | 长列表按日期 / 分组分段时的粘性分隔带 |
| `.mask-fade-r` / `.mask-fade-b` / `.mask-fade-b-lg` | 滚动区渐隐遮罩 |

### 设置型界面的三段式

所有「标题 — 说明 — 控件」的行用同一套写法：

```
.eyebrow           分组眉题
.section-title     区块标题
.hint-text         控件下方的一行说明
.settings-rows > .settings-row   标签 + 控件的一行
```

---

## 七、Windows 性能红线

以下四类写法是**已确认的卡顿来源**，不要写回来。

1. **大面积 `backdrop-filter`**（`backdrop-blur-md` 及以上）。
   半透明底色上的毛玻璃视觉收益趋零，GPU 成本却是满额。
   → 改用不透明底色 + 1px 分隔线。例外：`backdrop-blur-[2px]` 的全屏遮罩（半径极小）。
2. **大面积高斯模糊图层**（`blur-2xl` / `blur-3xl`），尤其是被 `scale` 动画的。
   → 大面积辉光改用 `radial-gradient`，成本几乎为零。
3. **动画 layout 属性**（`width` / `height` / `top` / `left` / `padding` / `margin`）。
   → 用 `transform` 替代；宽度折叠类动画（侧栏、160px 标签塌缩）属于例外，已登记。
4. **`filter: blur()`**（无论 CSS 还是内联）。
   → 祖先带 filter 会强制整棵子树进入独立渲染面并逐帧重新栅格化。

### 自动检查

```bash
npm run audit:ui     # 扫描 src/ 报告上述四类反模式
npm run verify       # 包含 audit:ui（以及 lint / i18n / 文档审计 / 错误码文档 / 单测 / 构建）
```

`scripts/ui-perf-audit.mjs` 里有一张 **ALLOW 例外表**——每一项都写明了理由。
**任何新增例外都应被质疑**：先想能不能改掉，而不是加进表里。

---

## 八、无障碍底线

- 焦点可见性已统一为品牌色 2px 描边（`:focus-visible`），**不要覆盖它**。
- 图标按钮必须有 `aria-label` 或 `title`；纯装饰图标加 `aria-hidden="true"`。
- 状态不能只用颜色表达——颜色之外要有文字或形状。
- 单选组用 `role="radiogroup"` + `role="radio"` + `aria-checked`（ARIA APG 模式），
  方向键 / Home / End 在组内循环。
- Tab 键只应进入 `tablist` / `radiogroup` 一次，之后用方向键移动
  （`useRovingTablist` 已实现此行为）。

---

## 九、自适应宽度与暗色 hover 约定

### 宽屏自适应

- **工作区页面不设固定的居中像素上限**：模型目录、调度方案、Agent 详情等卡片 / 列表型内容，
  内容列跟随所在面板全宽，卡片网格用
  `repeat(auto-fill, minmax(min(<最小卡宽>, 100%), 1fr))` 由可用宽度自动决定列数；
  不要用封顶的断点列数（例如固定三列）当最终上限——大屏下会留下成列空白。
- **表单型页面（设置）** 在窄容器里保持可读行宽，主区容器足够宽时放宽并改双列分组
  （`.settings-sections`：CSS multi-column 按高度自动配平，短卡下方不会留下整块空白），
  而不是把单列表格无限拉长，也不要在大屏里缩成居中一条窄带。
- 只有空态 / 引导 / 对话框这类「一次性提示」才限宽居中。
- 同一区域内的标题、工具条与内容列必须同宽对齐，避免「头部通栏、内容居中窄列」的错位。
- 需要密度上限的横条（如账号页 KPI 条）用内容上限宽度收住，不要让少数几格被拉散到整屏两端。

### 暗色 hover 覆盖

- 暗色变体写作 `@custom-variant dark (&:where(.dark, .dark *))`，**特异性为 0**；
  浅色 `hover:*` 会压过 `dark:*`，暗色下 hover 会直接变白底 / 深字。
- **任何浅色 hover 工具类（背景 / 文字 / 描边）都必须配同属性的 `dark:hover:*`**；
  半透明叠层（`hover:bg-white/15` 这类）在两种主题下都成立，不在此列。
- `npm run audit:ui` 的 R7 规则会拦截漏配的写法；不要把它当样式偏好绕过，
  也不要靠 `!important` / 提高特异性去压。
