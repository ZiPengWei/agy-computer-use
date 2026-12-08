<div align="center">
  <img src="assets/logo.png" width="96" height="96" alt="Computer Use Logo" />
  <h1>Computer Use</h1>
  <p><strong>Antigravity（反重力）跨平台本机真实桌面直控插件</strong></p>
  <p>无 Web 页面 · 无浏览器沙盒隔离 · 零外部 API 依赖 · 原生支持 macOS 与 Windows</p>
  <p>v1.4.0 | MIT License | Antigravity 2.0+ | Python &gt;= 3.10 | macOS / Windows</p>
  <p><strong>简体中文</strong> | <a href="README_EN.md">English</a></p>
  <p>
    <a href="#方式一发给-agent-一句话自动安装推荐">Agent 一键安装</a> |
    <a href="#方式二双击或命令行安装">手动安装</a> |
    <a href="#首次使用系统权限设置">权限设置</a> |
    <a href="#核心能力与内置-mcp-工具">内置工具</a> |
    <a href="#使用示例">使用示例</a> |
    <a href="#更新与卸载">卸载</a>
  </p>
</div>

---

> 直接让 Antigravity Agent 像人一样看到你的真实电脑屏幕，并直接移动鼠标、点击、拖拽、输入中英文文字以及操控本机桌面应用和浏览器——全部本地运行，不依赖第三方云端沙盒或额外模型 API Key。

## 环境要求

- 已安装并至少启动过一次 **Antigravity** 客户端
- 本机已安装 **Python 3.10 或更高版本**（安装脚本会自动复用已有依赖，若缺失则自动在插件目录内创建独立 `.venv` 虚拟环境并安装所需依赖，无需手工配置）

---

## 安装方式

### 方式一：发给 Agent 一句话自动安装（推荐）

直接复制下面任意一段提示词发送给 **Antigravity**（或其他支持本地命令执行的 Agent），它会自动完成下载、配环境、安装插件与权限自检：

#### 从 GitHub 直接一键安装 / 更新

```text
请帮我安装 Computer Use 桌面直控插件：https://github.com/ZiPengWei/agy-computer-use 。
请严格按以下步骤执行：
1. 将仓库浅克隆到系统临时目录（若当前目录已经是解压后的插件文件夹则直接使用当前目录），先阅读 README.md 与 docs/INSTALL_AGENT.md。
2. 按当前操作系统运行项目自带的统一安装脚本（macOS/Linux 执行 sh ./install.sh，Windows 执行 powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1），自动检测 Python 3.10+ 并在缺少依赖时自动创建插件专属 .venv 安装所需依赖。
3. 保留我现有的其他插件、账号配置和聊天记录，不要手动修改 config.json，也不要强制关闭或重启当前 Antigravity 客户端。
4. 安装完成后运行已安装插件的 permissions 自检（macOS 若尚未授权则额外执行一次 --request 触发系统权限提示），清理临时目录，核对插件版本与权限状态后把结果和管理入口 [computer-use](customization://computer-use) 告诉我。
```

#### 从本地已下载/解压的文件夹安装

```text
请阅读当前目录的 README.md 与 docs/INSTALL_AGENT.md，按当前操作系统运行项目自带的安装脚本帮我安装 Computer Use 插件。保留其他插件与配置，不要手动修改 config.json，也不要强制关闭当前客户端。安装完成后自检桌面权限状态并把管理入口 [computer-use](customization://computer-use) 告诉我。
```

> 给 AI Agent 阅读的完整安装执行规范见 [docs/INSTALL_AGENT.md](docs/INSTALL_AGENT.md)。

---

### 方式二：双击或命令行安装

从 [Releases](https://github.com/ZiPengWei/agy-computer-use/releases) 下载 `computer-use-plugin.zip` 并解压到任意文件夹（或 `git clone` 仓库）：

#### 一键双击安装
- **Windows**：直接双击 `install-windows.bat`
- **macOS**：直接双击 `install-macos.command`（若系统提示未验证开发者，右键选择「打开」或改用下方终端命令）

#### 命令行安装
- **macOS / Linux**：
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
  2. **辅助功能**（用于发送鼠标移动、点击、拖拽与键盘输入事件）
- **Windows**：开箱即用，无需额外隐私弹窗授权（如需操作管理员权限窗口，请以管理员身份运行 Antigravity）。

---

## 核心能力与内置 MCP 工具

安装并启用插件后，Antigravity 会自动加载内置技能 `computer-use` 与跨平台本地 Stdio MCP 服务 `computer-use`：

| 工具名 | 作用说明 |
| :--- | :--- |
| `desktop_permissions` | 检查当前系统权限状态（macOS 支持 `request_prompt=True` 触发系统授权弹窗） |
| `desktop_windows` | 列出当前屏幕上全部可见窗口的标题、所属应用、坐标边界以及前后 Z 轴层级（`z_index` / `occluded`） |
| `desktop_inspect_ui` | **零图像 Token** 读取目标窗口原生控件树（`[1] Button "确定"`）及可选系统离线 OCR 文本行，无需截屏即可看清界面 |
| `desktop_find_text` | **零图像 Token** 混合搜索窗口文字（支持 `\|` 或查询）：先查控件树（~15ms），未命中自动调用系统离线中英文 OCR |
| `desktop_click_text` | **零图像 Token** 一轮完成找字 + 后台无抢占点击（不移动用户物理鼠标、不抢前台焦点，带窗口内模拟 AI 光标） |
| `desktop_wait_text` | **零图像 Token** 本地轮询等待指定文字出现或消失（如 `"已完成\|失败"`） |
| `desktop_screenshot` | 按需截取整个桌面、区域或后台单窗口（~120ms），支持 `annotate_som=True` 编号标注与 `skip_if_unchanged=True` 帧差去重 |
| `desktop_exec` | 在持久 Python 会话（`session_id`）中一轮编排多步与多 App 协同，预置 `desktop.app()` / `desktop.apps()`、`pyautogui`、`log()`、`display()` |
| `desktop_close_session` | 关闭并清理指定的持久桌面会话 |

### 关键特性
- **免截图零图语义定位（提速 5~15×、省 80%~95% Token）**：内置跨平台无障碍控件树扫描（macOS `AXUIElement` / Windows UIA + `EnumChildWindows`）+ 零额外依赖系统原生离线中英文 OCR（macOS Apple `Vision.framework` 神经引擎热调用 ~80ms；Windows 10/11 原生 WinRT OCR）+ 纯 Pillow 图标模板匹配（ZNCC）+ 帧差去重与 Set-of-Marks `[1][2]` 按需标注，无需每步发整屏大图猜像素。
- **零物理鼠标抢占 & 后台无干扰直控**：默认不移动用户的真实物理鼠标、不抢前台窗口焦点、也不覆盖系统剪贴板（`USE_PHYSICAL_MOUSE = False`，后台启动 `open -g` / `SW_SHOWNOACTIVATE`），您在看网页、写代码或聊微信时，AI 可在后台静默操控目标应用。
- **窗口内限定模拟鼠标 + 精准 Z 轴层级跟随**：每个受控 App 拥有独立的窗口内 60 FPS 平滑模拟 AI 光标（严格裁剪在对应 App 窗口内部）、发光高亮边框与左上角 `● 正在控制 · <应用名>` 胶囊标识；悬浮层绑定在目标窗口正上方（macOS `NSNormalWindowLevel` + `orderWindow_relativeTo_` / Windows `SetWindowPos` 非置顶层级），当您用其他窗口盖住受控 App 时，光框、模拟鼠标与胶囊会自然被压在底层，绝不漂浮遮挡您正在看的前台应用。
- **多 App 同时协同控制 & 后台独立截屏**：通过 `desktop.apps("App1", "App2")` 或 `desktop_screenshot(app="...")` 支持多个应用同时或协同操控，即使目标 App 被压在最底层也能 ~120ms 独立截屏并精准点击/输入，多应用并发时自动展示彩色协同徽标（`● 协同控制 [1/2] · ...`）。
- **系统级截屏隔离与灵活开关**：悬浮层通过系统级隔离（macOS `NSWindowSharingNone` / Windows `WDA_EXCLUDEFROMCAPTURE`）完全不进入 AI 截屏画面；可通过 `desktop.set_hud(False)`、`desktop.SMOOTH_MOVE = False` 或 `desktop.USE_PHYSICAL_MOUSE = True` 按需切换。
- **物理急停保护**：默认开启 `pyautogui.FAILSAFE = True`，无论前台还是后台操控期间，只要将您的物理鼠标快速移至屏幕左上角 `(0, 0)` 即可随时立即中断。

---

## 使用示例

插件启用后，在**任意新会话、任意工作区**中都可以直接用自然语言指挥 Antigravity 操控你的电脑：

- 「截屏看看我现在电脑桌面上打开了哪些应用窗口」
- 「帮我控制电脑打开浏览器并进入 Google 搜索页面」
- 「帮我把桌面上现在开着的软件切到前台，并点击右上角按钮」
- 「打开计算器帮我算一下 128 × 64 并截图给我看」

---

## 更新与卸载

- **更新**：重新向 Agent 发送上方一键安装提示词，或拉取最新源码重新运行 `install.sh` / `install.ps1` 覆盖安装即可。
- **卸载（推荐）**：直接在 Antigravity **自定义（Customizations）** 页面中找到 **Computer Use** 点击停用或卸载。
- **命令行清理本地插件目录**：
  - macOS / Linux：`sh ./uninstall.sh --force-files`
  - Windows PowerShell：`powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
