<div align="center">
  <img src="assets/logo.png" width="96" height="96" alt="Computer Use Logo" />
  <h1>Computer Use</h1>
  <p><strong>Antigravity（反重力）跨平台纯 Rust 零依赖本机桌面直控插件</strong></p>
  <p>无需 Python · 无需 Rust · 无浏览器沙盒隔离 · 零外部 API 依赖 · 原生支持 macOS 与 Windows</p>
  <p>v2.7.0 | Pure Rust Native Binary | MIT License | Antigravity 2.0+ | macOS (arm64/x64) &amp; Windows (x64)</p>
  <p><strong>简体中文</strong> | <a href="README_EN.md">English</a></p>
  <p>
    <a href="#方式一发给-agent-一句话自动安装推荐">Agent 一键安装</a> |
    <a href="#方式二双击或命令行安装">手动安装</a> |
    <a href="#首次使用系统权限设置">权限设置</a> |
    <a href="#核心能力与内置-mcp-工具">内置工具</a> |
    <a href="#使用示例">使用示例</a> |
    <a href="#更新与卸载">卸载</a>
  </p>
  <p><img src="assets/banner.png" width="100%" alt="Computer Use Executive Architecture Banner" /></p>
</div>

---

> 直接让 Antigravity Agent 像人一样看到并操控你的真实电脑桌面应用和浏览器——**v2.0.0 全量重写为纯原生 Rust 单一二进制**，终端用户**零环境依赖（无需 Python、无需 Rust、无需 `.venv` 与 `pip`）**，解压双击即用，全部本地运行，不依赖第三方云端沙盒或任何外部模型 API Key。

## 环境要求

- 已安装并至少启动过一次 **Antigravity** 客户端
- **无需安装 Python、无需安装 Rust、无需安装 VC++ 运行库**：官方 Release 安装包已预编译内置 `macOS Apple Silicon (arm64)`、`macOS Intel (x64)` 与 `Windows x64 (静态链接 CRT)` 三平台原生二进制，开箱即用。

---

## 安装方式

### 方式一：发给 Agent 一句话自动安装（推荐）

直接复制下面任意一段提示词发送给 **Antigravity**（或其他支持本地命令执行的 Agent），它会自动完成下载、部署原生二进制、安装插件与权限自检：

#### 从 GitHub 直接一键安装 / 更新

```text
请帮我安装 Computer Use 桌面直控插件：https://github.com/ZiPengWei/agy-computer-use 。
请直接一步到位执行（无需额外调用 GitHub API 探路）：
1. 直接从 `https://github.com/ZiPengWei/agy-computer-use/releases/latest/download/computer-use-plugin.zip` 下载安装包到系统临时目录并解压（若当前目录已有 `plugin.json` 则直接使用当前目录；若下载失败再浅克隆仓库）。
2. 按当前操作系统运行项目自带的零依赖安装脚本（macOS 执行 `sh ./install.sh`，Windows 执行 `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1`），自动部署对应平台的纯 Rust 原生二进制并热刷新 MCP 服务（无需 Python 或 Rust）。
3. 保留我现有的其他插件、账号配置和聊天记录，不要手动修改 `config.json`，也不要强制关闭或重启当前 Antigravity 客户端。
4. 运行已安装插件的 `permissions` 自检（macOS 若尚未授权再执行一次 `--request`），清理临时目录，汇报版本号、权限状态和管理入口 `[computer-use](customization://computer-use)`。
```

#### 从本地已下载/解压的文件夹安装

```text
请阅读当前目录的 README.md 与 docs/INSTALL_AGENT.md，按当前操作系统运行项目自带的零依赖安装脚本帮我安装 Computer Use 插件。保留其他插件与配置，不要手动修改 config.json，也不要强制关闭当前客户端。安装完成后自检桌面权限状态并把管理入口 [computer-use](customization://computer-use) 告诉我。
```

> 给 AI Agent 阅读的完整安装执行规范见 [docs/INSTALL_AGENT.md](docs/INSTALL_AGENT.md)。

---

### 方式二：双击或命令行安装

从 [Releases](https://github.com/ZiPengWei/agy-computer-use/releases) 下载 `computer-use-plugin.zip` 并解压到任意文件夹（已内置三平台预编译二进制）：

#### 一键双击安装
- **Windows**：直接双击 `install-windows.bat`
- **macOS**：直接双击 `install-macos.command`（若系统提示未验证开发者，右键选择「打开」或改用下方终端命令）

#### 命令行安装
- **macOS**：
  ```sh
  sh ./install.sh
  ```
- **Windows（PowerShell）**：
  ```powershell
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
  ```

安装完成后无需重启客户端，在 Antigravity **自定义（Customizations）** 页面中即可看到 **Computer Use** 插件，支持一键启停。

---

## 首次使用：系统权限设置

- **macOS**：前往 **系统设置 → 隐私与安全性**，分别勾选 **Antigravity**：
  1. **屏幕录制**（用于查看真实应用窗口画面；未开启时系统仅返回纯色桌面背景）
  2. **辅助功能**（用于读取原生控件树及后台投递点击与键盘事件）
- **Windows**：开箱即用，无需额外隐私弹窗授权（如需操作管理员权限窗口，请以管理员身份运行 Antigravity）。

---

## 核心能力与内置 MCP 工具

安装并启用插件后，Antigravity 会自动加载内置技能 `computer-use` 与纯 Rust 原生本地 Stdio MCP 服务 `computer-use`（共 **20 个工具** + **侧边栏可视化控制台**）：

| 工具名 | 作用说明 |
| :--- | :--- |
| `desktop_permissions` | 检查当前系统权限状态（macOS 支持 `request=true` 触发系统授权弹窗） |
| `desktop_windows` | 列出当前屏幕上全部可见窗口的标题、所属应用、坐标边界以及前后 Z 轴层级（`z_index` / `occluded`） |
| `desktop_open_app` | **智能识应用秒开**：支持中文名/别名/Bundle ID 自动穿透子目录（如 `/Applications/设计/`）与 Windows 开始菜单秒开应用，并同步报告阻塞启动弹窗 |
| `desktop_menu` | **原生顶部菜单栏直控（~50ms）**：直连 macOS `AXMenuBar` / Win32 `HMENU`，一步执行 `["文件", "新建草稿"]`、`["文件", "导入"]`，零坐标、绕过自绘按钮 |
| `desktop_file_dialog` | **系统文件选择框一键直通**：一步驱动 macOS `NSOpenPanel`/`NSSavePanel` 与 Windows `#32770` 对话框，按目录/后缀精准多选并确认导入，零剪贴板、零输入法干扰 |
| `desktop_inspect_ui` | **零图像 Token** 读取目标窗口原生控件树（自动唤醒 macOS Electron/Chromium/CEF 进程无障碍树、Windows 原生 COM UIA 批量扫描，返回防漂移 `snapshot_id` 与控件 `token`）及可选系统离线 OCR 文本行 |
| `desktop_find_text` | **零图像 Token** 混合搜索窗口文字（支持 `\|` 或查询）：先查控件树（~15ms），未命中自动调用系统离线中英文 OCR |
| `desktop_click_text` | **零图像 Token** 一轮完成找字 + 后台无抢占点击（支持传入 `snapshot_id`/`element_token` 防漂移校验，不移动物理鼠标、不抢前台焦点） |
| `desktop_act` | **状态化精准语义操控**：基于 `element_token` / `snapshot_id` / `capture_id` 执行防过期漂移的 `click`、`double_click`、`set_value`、`focus`、`toggle`、`select`，并自动执行动作后回读校验 |
| `desktop_browser` | **纯 Rust 环回 CDP 浏览器直控**：零外部依赖直连本机 `127.0.0.1` Chrome/Edge/Brave/Electron 调试端口（`targets`/`inspect`/`navigate`/`click`/`set_value`/`eval`），支持显式授权与原生窗口唯一绑定 |
| `desktop_wait_text` | **零图像 Token** 本地轮询等待指定文字出现（如 `"已完成\|失败"`） |
| `desktop_screenshot` | 按需截取整个桌面、区域或后台单窗口（macOS 零落盘内存直出、Windows PrintWindow 黑屏自动切换 D3D11 WGC），默认输出高速 JPEG（`quality=80`/`max_width=1280`，可选无损 PNG），内置 256×160 Luma 帧门控与 `changed_rect`，返回 `capture_id` 并支持 `annotate_som=true`、`annotate_grid=true` 与 `skip_if_unchanged=true` |
| `desktop_annotate` | **Z 轴非侵入引导批注（教学/引导模式）**：在目标窗口 Z 轴正上方绘制高亮框、圆圈、指示点、箭头或卡片提示，自动跟随窗口移动，按一次 `Esc` 即可清除 |
| `desktop_routine` | **无坐标语义宏（`{{param}}` 参数化）**：将高频多步桌面流程保存为无坐标语义 Routine，单次调用即可本地零思考连续回放 |
| `desktop_draw` | **设计师画板/白板绘图**：无弧度多点连续笔触、Catmull-Rom 平滑曲线、矩形/圆角矩形/圆/椭圆/箭头，及带修饰键（`Shift`/`Alt`/`Space`）的矢量框选拖拽（中断自动回滚防拖坏画布） |
| `desktop_batch` | **自适应微决策一轮多步编排**：通过声明式 JSON 数组一次连续执行多步动作，支持 `if_text`/`unless_text` 条件守卫、`optional`/`on_error` 容错、`wait_appear_ms` 自动等待、`set_field` 填表及动作融合 `ui_delta` 返回 |
| `desktop_exec` | **纯 Rust 内嵌 Rhai 脚本沙箱**：持久会话（`session_id`）保留变量与多应用句柄（`app()`、`click_text()`、`draw_path()`、`screenshot_grid()`、`display()` 等），零 Python 依赖 |
| `desktop_close_session` | 关闭并清理指定的持久桌面会话与悬浮控制层 |
| `desktop_dashboard` | **内置可视化控制台面板**（可在 Antigravity 侧边栏与右侧 `+` 菜单直接打开）：查看版本/权限/HUD 状态，点击 **「检查更新 / 一键升级」** 热更新插件 |
| `desktop_update` | 查询最新 GitHub Release（`action="check"`）或执行纯 Rust 零依赖一键热升级（`action="upgrade"`） |

### 关键特性
- **全链路极速提速引擎与自绘控件原语（`v2.7.0` 新增）**：修复 macOS `layer=3..23` 浮动/模态子窗口漏检，动作返回 `ui_delta` 自动穿透新弹窗并附带 **`active_modal`**（含独立 `window_id`、实时 `el_X_Y` 令牌与 `ocr_preview`）；`desktop_screenshot` / `desktop_batch` / Rhai 新增窗口逻辑 **`crop` 局部 1:1 ROI 裁剪（支持偏移网格标尺）+ `include_ocr` / `ocr_region` 同轮行内 OCR**，彻底消灭截屏落盘二次 `read_file` 回合税；新增 O(W×H) 像素帧差悬停按钮自动捕获 **`hover_click_emerging`**、本地闭环滚屏找字 **`scroll_until_text`** 与自适应 **`wait_settled`**；内置 **`desktop-operator`** 快车道子代理与剪映专业版实战速查卡。
- **极速零外置模型闭环与低延迟执行引擎（`v2.6.0` 新增）**：高频写动作（`desktop_open_app`、`desktop_menu`、`desktop_click_text`、`desktop_act`、`desktop_batch`）默认融合返回轻量 **`ui_delta`** 控件快照增量，直接省去二次 `inspect_ui` 往返；`desktop_batch` 支持 `if_text`/`unless_text` 条件分支、`optional` 容错与 `wait_appear_ms` 自适应等待；新增无坐标语义宏 **`desktop_routine`**、macOS 零落盘内存截屏、默认高速 JPEG + 256×160 Luma 帧门控与自适应 settle 轮询；内置 `SKILL.md` 指导对 4 步以上探索任务自动委派低延迟 Flash 子代理快车道，彻底告别每步长思考卡顿。
- **Z 轴非侵入引导批注 & 企业级本地安全防线（`v2.6.0` 新增）**：新增 **`desktop_annotate`** 在窗口 Z 轴正上方绘制随窗口平移的引导框/圆圈/箭头/卡片（按一次 `Esc` 清除）；底层硬屏蔽 macOS `AXSecureTextField` 与 Windows `UIA_IsPassword` 密码框子树、自动脱敏密钥日志、拦截终端混淆危险命令与不可逆高危点击（`confirmation_required`）、校验 PID+启动时间戳防进程复用（`process_recycled`）、支持 macOS Carbon TIS / Windows `VkKeyScanExW` 动态国际键盘布局，并新增 **1 秒内双击 `Esc` 全局急停** 与异常拖拽原点回滚保护。
- **插件内置可视化控制台与一键热升级**：基于 Antigravity 原生 MCP App（`ui://computer-use/dashboard.html`），可在左侧边栏、右侧 `+` 面板或对话中直接打开 **Computer Use 控制台**，实时查看版本、权限与 HUD 状态，一键点击 **「检查更新 / 一键升级」** 自动下载、验签、原子热替换并重载引擎（亦支持 `computer-use cli update`）。
- **100% 纯 Rust 零环境依赖**：单一原生可执行程序同时承担 MCP Server、原生 60 FPS HUD 守护进程与 CLI，启动毫秒级、内存极低，彻底消除 Python 版本冲突、`.venv` 损坏与依赖安装失败问题。
- **免截图零图语义定位（提速 5~15×、省 80%~95% Token）**：直连系统原生无障碍 API（macOS `AXUIElement` + 自动 `AXManualAccessibility`/`AXEnhancedUserInterface` 唤醒 Electron/Chromium/CEF 进程与后台 `AXWebArea` 脏树刷新；Windows 原生 COM `UI Automation (UIA)` 批量缓存扫描 + `PrintWindow`/D3D11 `Windows Graphics Capture (WGC)` 自动兜底）+ 系统原生离线中英文 OCR（macOS Apple `Vision.framework` / Windows WinRT `OcrEngine`）+ 纯 Rust 粗到精 ZNCC 图标模板匹配与 Set-of-Marks `[1][2]` 标注。
- **防漂移状态化令牌与精确后台安全契约**：`desktop_inspect_ui` 与 `desktop_screenshot` 自动签发 `snapshot_id`/`element_token`/`capture_id`，窗口缩放或控件消失时自动拦截并输出结构化拒绝码（`snapshot_stale`、`capture_stale`、`background_unavailable`、`background_uipi_blocked`、`cdp_not_bound`、`policy_denied`）；macOS 升级 SkyLight 动态符号投递 + 同 PID 多窗口后台按键防串窗守卫，Windows 内置 UIPI 完整性级别检测。
- **纯 Rust 零依赖环回 CDP 桥接与参数级策略沙盒**：内置 `desktop_browser`（严格环回 `127.0.0.1`/`::1`/`localhost` + 显式 Profile 授权 + 原生窗口唯一绑定），并支持通过 `COMPUTER_USE_POLICY_FILE` 加载 JSON/YAML 策略文件（Fail-closed 启动、工具白/黑名单与参数约束校验）。
- **设计师画板与白板绘图增强套件**：在无文字画布上可通过 `annotate_grid=true` 叠加自适应 Retina/高 DPI 的逻辑坐标网格标尺，配合 `desktop_draw` 实现无弧度直线、多点折线、Catmull-Rom 自由平滑曲线、正圆/椭圆/箭头，以及 `Shift+拖拽`（正圆/正方形）、`Space+拖拽`（抓手平移）、`Cmd/Ctrl+滚轮`（缩放画布）等修饰键伴随操作。
- **零物理鼠标抢占 & 后台无干扰直控**：默认不移动用户的真实物理鼠标、不抢前台窗口焦点、也不覆盖系统剪贴板（后台启动 `open -g -a` / `start /min`），您在看网页、写代码或聊微信时，AI 可在后台静默操控目标应用。
- **窗口内限定模拟鼠标 + 精准 Z 轴层级跟随**：每个受控 App 拥有独立的窗口内 60 FPS 平滑模拟 AI 光标（严格裁剪在对应 App 窗口内部）、发光高亮边框与左上角 `● 正在控制 · <应用名>` 胶囊标识；悬浮层绑定在目标窗口正上方（macOS `NSNormalWindowLevel` + `orderWindow:relativeTo:` / Windows 非置顶 `SetWindowPos`），当您用其他窗口盖住受控 App 时，光框、模拟鼠标与胶囊自然被压在底层，绝不漂浮遮挡前台应用。
- **多 App 同时协同控制 & 系统级截屏隔离**：支持多个应用同时协同操控并展示彩色协同徽标（`● 协同控制 [1/2] · ...`）；悬浮层自动从截屏中隔离（macOS `NSWindowSharingNone` / Windows `WDA_EXCLUDEFROMCAPTURE`）。
- **物理与快捷键双重急停保护**：无论前台还是后台操控期间，**1 秒内连续双击 `Esc`** 或将物理鼠标移至屏幕左上角 `(0, 0)` 均可随时立即中断自动化（按一次 `Esc` 仅清除引导批注）。

---

## 使用示例

插件启用后，在**任意新会话、任意工作区**中都可以直接用自然语言指挥 Antigravity 操控你的电脑：

- 「截屏看看我现在电脑桌面上打开了哪些应用窗口」
- 「在后台打开计算器帮我算 128 × 64，不要打断我当前的鼠标和窗口」
- 「帮我控制电脑打开浏览器并进入 Google 搜索页面」
- 「同时协同控制计算器和文本编辑，把计算结果写进文本编辑里」

---

## 更新与卸载

- **更新（推荐插件内一键升级）**：在 Antigravity 侧边栏 / 右侧 `+` 菜单打开 **Computer Use** 控制台点击 **「一键升级」**，或对 Agent 说「帮我检查并升级 computer-use 插件」，亦可在终端执行 `run-cli.sh update` / `run-cli.cmd update`（或重新运行 `install.sh` / `install.ps1` 覆盖安装）。
- **卸载（推荐）**：直接在 Antigravity **自定义（Customizations）** 页面中找到 **Computer Use** 点击停用或卸载。
- **命令行清理本地插件目录**：
  - macOS：`sh ./uninstall.sh --force-files`
  - Windows PowerShell：`powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
