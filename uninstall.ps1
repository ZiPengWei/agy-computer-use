param(
    [switch]$ForceFiles
)
$ErrorActionPreference = "Stop"
$TargetDir = if ($env:ANTIGRAVITY_PLUGIN_DIR) { $env:ANTIGRAVITY_PLUGIN_DIR } else { Join-Path $env:USERPROFILE ".gemini\config\plugins\computer-use" }

if ($ForceFiles) {
    if (Test-Path $TargetDir) {
        Remove-Item -Recurse -Force $TargetDir
        Write-Host "Removed plugin directory: $TargetDir"
    } else {
        Write-Host "Plugin directory not found: $TargetDir"
    }
    exit 0
}

Write-Host "提示：推荐直接在 Antigravity 自定义（Customizations）页面中停用或卸载 computer-use 插件。"
Write-Host "如需手动删除本地插件目录文件，请运行: .\uninstall.ps1 -ForceFiles"
