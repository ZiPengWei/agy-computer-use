$ErrorActionPreference = "Stop"

$SrcRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$TargetDir = if ($env:ANTIGRAVITY_PLUGIN_DIR) { $env:ANTIGRAVITY_PLUGIN_DIR } else { Join-Path $env:USERPROFILE ".gemini\config\plugins\computer-use" }
$OldPluginDir = Join-Path $env:USERPROFILE ".gemini\config\plugins\macos-computer-use"
$OldSkillDir = Join-Path $env:USERPROFILE ".gemini\config\skills\computer-use"

New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $TargetDir "assets") | Out-Null

Copy-Item -Force (Join-Path $SrcRoot "plugin.json") (Join-Path $TargetDir "plugin.json")
Copy-Item -Force (Join-Path $SrcRoot "README.md") (Join-Path $TargetDir "README.md")
Copy-Item -Force (Join-Path $SrcRoot "README_EN.md") (Join-Path $TargetDir "README_EN.md")
Copy-Item -Force (Join-Path $SrcRoot "LICENSE") (Join-Path $TargetDir "LICENSE")
Copy-Item -Force (Join-Path $SrcRoot "requirements-macos.txt") (Join-Path $TargetDir "requirements-macos.txt")
Copy-Item -Force (Join-Path $SrcRoot "requirements-windows.txt") (Join-Path $TargetDir "requirements-windows.txt")
Copy-Item -Force (Join-Path $SrcRoot "assets\logo.png") (Join-Path $TargetDir "assets\logo.png")

foreach ($subdir in @("docs", "scripts", "skills", "computer_use")) {
    $dst = Join-Path $TargetDir $subdir
    if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
    Copy-Item -Recurse -Force (Join-Path $SrcRoot $subdir) $dst
}

function Resolve-Python([string]$CheckCode) {
    $candidates = @()
    if ($env:COMPUTER_USE_PYTHON) { $candidates += $env:COMPUTER_USE_PYTHON }
    $venvPy = Join-Path $TargetDir ".venv\Scripts\python.exe"
    if (Test-Path $venvPy) { $candidates += $venvPy }

    $pyCmd = Get-Command python -ErrorAction SilentlyContinue
    if ($pyCmd) { $candidates += $pyCmd.Source }
    $py3Cmd = Get-Command python3 -ErrorAction SilentlyContinue
    if ($py3Cmd) { $candidates += $py3Cmd.Source }

    foreach ($cand in $candidates) {
        if (-not $cand -or -not (Test-Path $cand)) { continue }
        & $cand -c $CheckCode *> $null
        if ($LASTEXITCODE -eq 0) { return $cand }
    }

    $pyLauncher = Get-Command py -ErrorAction SilentlyContinue
    if ($pyLauncher) {
        $resolved = & $pyLauncher.Source -3 -c "import sys; print(sys.executable)" 2>$null
        if ($LASTEXITCODE -eq 0 -and $resolved -and (Test-Path $resolved.Trim())) {
            & $resolved.Trim() -c $CheckCode *> $null
            if ($LASTEXITCODE -eq 0) { return $resolved.Trim() }
        }
    }
    return $null
}

$readyPy = Resolve-Python "import sys; assert sys.version_info >= (3, 10); import PIL, mcp"
if (-not $readyPy) {
    $basePy = Resolve-Python "import sys; assert sys.version_info >= (3, 10)"
    if (-not $basePy) {
        throw "未检测到 Python 3.10+。请先安装 Python 3.10 或更高版本（https://www.python.org/downloads/），勾选 Add Python to PATH 后重新运行安装。"
    }
    Write-Host "Creating plugin virtualenv with $basePy and installing Windows dependencies..."
    $venvDir = Join-Path $TargetDir ".venv"
    & $basePy -m venv $venvDir
    $venvPy = Join-Path $venvDir "Scripts\python.exe"
    & $venvPy -m pip install --upgrade pip
    & $venvPy -m pip install -r (Join-Path $TargetDir "requirements-windows.txt")
    $readyPy = $venvPy
}

[System.IO.File]::WriteAllText((Join-Path $TargetDir ".python-bin"), $readyPy, [System.Text.UTF8Encoding]::new($false))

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

Write-Host "Installed Antigravity plugin to: $TargetDir"
Write-Host "Configured Python runtime: $readyPy"
