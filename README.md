<div align="center">
  <img src="assets/logo.png" width="96" height="96" alt="Computer Use Logo" />
  <h1>Computer Use</h1>
  <p><strong>Antigravity（反重力）跨平台本机真实桌面直控插件</strong></p>
  <p>无 Web 页面 · 无浏览器沙盒隔离 · 零外部 API 依赖 · 原生支持 macOS 与 Windows</p>
  <p>v1.2.0 | MIT License | Antigravity 2.0+ | Python &gt;= 3.10 | macOS / Windows</p>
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
| `desktop_screenshot` | 截取当前真实桌面（支持全屏或指定 `[x, y, w, h]` 区域），直接返回原生 PNG 画面与分辨率/光标/前台应用信息 |
| `desktop_windows` | 列出当前屏幕上全部可见窗口的标题、所属应用与坐标边界 `{x, y, width, height}` |
| `desktop_exec` | 在持久 Python 会话（`session_id`）中直接运行操控代码，跨轮保留变量，预置 `pyautogui`、`desktop`、`log()`、`display()` |
| `desktop_close_session` | 关闭并清理指定的持久桌面会话 |

### 关键特性
- **实时应用控制标识（类桌面级 HUD）**：操控任意应用时，自动识别目标窗口并在其外沿绘制柔和发光高亮边框，同时在应用左上角悬浮展示 `● 正在控制 · <应用名>` 胶囊徽标与实时动作提示（支持多显示器跟随、点击穿透、不抢焦点，且闲置自动淡出）。
- **60 FPS 平滑模拟鼠标与点击反馈**：默认采用自然微弧与缓动算法平滑滑行（告别瞬间瞬移），并叠加清晰可见的模拟 AI 指针、`AI` 标签、渐变移动拖尾与左键/双击/右键扩散波纹；悬浮层通过系统级隔离（macOS `NSWindowSharingNone` / Windows `WDA_EXCLUDEFROMCAPTURE`）完全不进入 AI 截屏画面。如需极速模式或静音界面，可通过 `desktop.set_hud(False)`、`desktop.SMOOTH_MOVE = False` 或 `duration=0` 随时调整。
- **跨平台原生实现**：macOS 基于 `Quartz` / `AppKit` / `Pillow`（自动适配 Retina 缩放比映射逻辑坐标）；Windows 基于 Win32 `ctypes.windll.user32`（DPI 感知）+ `PIL.ImageGrab` + `SendInput` Unicode 输入。
- **跨轮持久上下文**：同一 `session_id` 在多次工具调用之间保留 Python 全局变量与真实桌面状态，形成「截屏观察 → 执行动作 → 再次截屏核验」的完整闭环。
- **中英文与长文本友好**：内置 `desktop.paste_text("中文内容")`（macOS 自动 `Cmd+V`，Windows 自动 `Ctrl+V`）与 Unicode 直输。
- **物理急停保护**：默认开启 `pyautogui.FAILSAFE = True`，执行期间只要将鼠标快速移至屏幕左上角 `(0, 0)` 即可立即中断操控。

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
