@echo off
chcp 65001 >nul
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1"
echo.
if %ERRORLEVEL%==0 (
  echo 安装完成！打开 Antigravity 自定义（Customizations）页面即可看到 Computer Use 插件。
) else (
  echo 安装未完成，请检查上方错误信息（确认已安装 Python 3.10+）。
)
pause
