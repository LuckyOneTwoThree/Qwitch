# Qwitch 品牌定位与命名规范

## 品牌名称

- **唯一主品牌：Qwitch**（**Q**uota + S**witch**，读音 `/kwɪtʃ/`）
- **中文产品描述：本地 AI 工具账号与额度工作台**
- **英文产品描述：Local-first AI account & quota manager**

名称 **Qwitch** 融合 **Quota（额度）** 与 **Switch（切换）**，同时谐音 *Quick Switch*。为保持现代开发者工具的简洁质感，项目在中英文语境下均统一使用 **Qwitch** 作为唯一主名，不额外强设中文音译或别名。

### 名称使用规范

- 中文界面与中文文档直接写作 **Qwitch**；首次需要解释定位时，可搭配「Qwitch · 本地 AI 工具账号与额度工作台」。
- 英文界面与英文文档统一写作 **Qwitch**。
- 避免使用「快切」「助手」「神器」等冗余后缀。

> 注：工程配置、数据目录（`qwitch`）、数据库（`qwitch.db`）、Tauri 标识符（`dev.qwitch.app`）与 IPC 事件前缀（`qwitch://`）已统一迁移至 Qwitch，并在启动时自动兼容迁移旧版 `quiver` 数据目录与钥匙串主密钥。

## 品牌气质

**Qwitch** 应传达：**克制、精准、本地可控（Local-First）、安全可信**。它是一个专注多账号会话收纳、额度水位监控与桌面端一键冷切换的工程化工作台。

## 图标设计状态

- **主视觉规范（Mirror-Shift Q）**：采用「双瓣错位互锁」纯平几何图腾——冷瓷白浅色底座（`#FFFFFF → #EDF1F5`）、左上深炭黑 180° 主弧（`#1E242E → #0F1319`）与右下 45° 错位互锁的翡翠绿尖角半体（`#10B981 → #059669`），在单一极简轮廓中统一表达 **Q**、**Switch（错位切换）** 与 **双端网关互锁**。
- **多端同源资产**：
  - `docs/assets/qwitch-icon.svg` / `qwitch-icon.png`：macOS HIG 安全区版（矢量安全区 `864×864`，导出 `1024×1024`），用于 Dock、README 及全平台打包源；
  - `public/icons/qwitch.svg` 与 `src/components/ToolBrandIcon.tsx`（`QwitchLogo`）：满幅矢量版，用于浏览器 Favicon、侧栏与托盘顶部；
  - `docs/assets/qwitch-tray-template.svg` / `src-tauri/icons/tray-template.png`：与主标同源的单色自适应菜单栏模板图标（矢量 `24×24`、栅格 `32×32`，菜单栏按系统缩放显示）。
