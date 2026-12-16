$ErrorActionPreference = "Stop"

$SrcRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$TargetDir = if ($env:ANTIGRAVITY_PLUGIN_DIR) { $env:ANTIGRAVITY_PLUGIN_DIR } else { Join-Path $env:USERPROFILE ".gemini\config\plugins\computer-use" }
$OldPluginDir = Join-Path $env:USERPROFILE ".gemini\config\plugins\macos-computer-use"
$OldSkillDir = Join-Path $env:USERPROFILE ".gemini\config\skills\computer-use"
$ReleaseBase = if ($env:COMPUTER_USE_RELEASE_BASE) { $env:COMPUTER_USE_RELEASE_BASE } else { "https://github.com/ZiPengWei/agy-computer-use/releases/latest/download" }

$Plat = "win32-x64"
$BinDir = Join-Path $TargetDir "bin\$Plat"
$TargetBin = Join-Path $BinDir "computer-use.exe"

# Stop running HUD daemon, legacy v1.x Python MCP/service processes, and older native binaries
$ExistingCli = Join-Path $TargetDir "scripts\run-cli.cmd"
if (Test-Path $ExistingCli) {
    try { & $ExistingCli stop-hud *> $null } catch {}
}
try {
    $staleProcs = Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object {
        ($_.CommandLine -match 'computer_use\.(mcp_server|desktop_service)') -or
        ($_.ExecutablePath -and $_.ExecutablePath.StartsWith($TargetDir, [System.StringComparison]::OrdinalIgnoreCase))
    }
    foreach ($p in $staleProcs) {
        try { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue } catch {}
    }
} catch {}

New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $TargetDir "assets") | Out-Null
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

# Clean up legacy Python v1.x files
foreach ($oldItem in @(".venv", ".python-bin", "computer_use", "requirements-macos.txt", "requirements-windows.txt", "verify_desktop.py")) {
    $oldPath = Join-Path $TargetDir $oldItem
    if (Test-Path $oldPath) {
        Remove-Item -Recurse -Force $oldPath
    }
}

Copy-Item -Force (Join-Path $SrcRoot "plugin.json") (Join-Path $TargetDir "plugin.json")
Copy-Item -Force (Join-Path $SrcRoot "README.md") (Join-Path $TargetDir "README.md")
Copy-Item -Force (Join-Path $SrcRoot "README_EN.md") (Join-Path $TargetDir "README_EN.md")
Copy-Item -Force (Join-Path $SrcRoot "LICENSE") (Join-Path $TargetDir "LICENSE")
Copy-Item -Force (Join-Path $SrcRoot "assets\logo.png") (Join-Path $TargetDir "assets\logo.png")
if (Test-Path (Join-Path $SrcRoot "assets\banner.png")) {
    Copy-Item -Force (Join-Path $SrcRoot "assets\banner.png") (Join-Path $TargetDir "assets\banner.png")
}

foreach ($subdir in @("agents", "docs", "scripts", "skills")) {
    $srcSub = Join-Path $SrcRoot $subdir
    if (Test-Path $srcSub) {
        $dst = Join-Path $TargetDir $subdir
        if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
        Copy-Item -Recurse -Force $srcSub $dst
    }
}

# 3-tier zero-environment binary resolution
$BundledPlatBin = Join-Path $SrcRoot "bin\$Plat\computer-use.exe"
$BundledRootBin = Join-Path $SrcRoot "bin\computer-use.exe"

if (Test-Path $BundledPlatBin) {
    Copy-Item -Force $BundledPlatBin $TargetBin
    Write-Host "Installed bundled native binary ($Plat)."
} elseif (Test-Path $BundledRootBin) {
    Copy-Item -Force $BundledRootBin $TargetBin
    Write-Host "Installed bundled native binary."
} else {
    $DlUrl = "$ReleaseBase/computer-use-$Plat.exe"
    Write-Host "Downloading precompiled native binary ($Plat) from $DlUrl ..."
    $downloaded = $false
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $DlUrl -OutFile $TargetBin -UseBasicParsing
        $downloaded = (Test-Path $TargetBin) -and ((Get-Item $TargetBin).Length -gt 100000)
    } catch {
        $downloaded = $false
    }

    if ($downloaded) {
        Write-Host "Downloaded precompiled binary ($Plat)."
    } elseif ((Test-Path (Join-Path $SrcRoot "Cargo.toml")) -and (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Host "Download unavailable; building native Rust binary from source..."
        Push-Location $SrcRoot
        try {
            & cargo build --release
        } finally {
            Pop-Location
        }
        Copy-Item -Force (Join-Path $SrcRoot "target\release\computer-use.exe") $TargetBin
        Write-Host "Built and installed native binary from source."
    } else {
        if (Test-Path $TargetBin) { Remove-Item -Force $TargetBin }
        throw "未能找到或下载预编译原生程序（$Plat），且本机未安装 Rust/Cargo。请从 https://github.com/ZiPengWei/agy-computer-use/releases/latest 下载完整 computer-use-plugin.zip 解压后重新运行安装。"
    }
}

try { Unblock-File -Path $TargetBin -ErrorAction SilentlyContinue } catch {}

$runMcpCmd = Join-Path $TargetDir "scripts\run-mcp.cmd"
$mcpConfig = @{
    mcpServers = @{
        "computer-use" = @{
            command = $runMcpCmd
            args = @()
        }
    }
} | ConvertTo-Json -Depth 5

[System.IO.File]::WriteAllText((Join-Path $TargetDir "mcp_config.json"), $mcpConfig, [System.Text.UTF8Encoding]::new($false))

foreach ($legacy in @($OldPluginDir, $OldSkillDir)) {
    if (Test-Path $legacy) {
        Remove-Item -Recurse -Force $legacy
        Write-Host "Removed legacy directory: $legacy"
    }
}

Write-Host "Installed Antigravity plugin (Pure Rust v2.7.0, zero Python required) to: $TargetDir"
Write-Host "Native binary: $TargetBin"
