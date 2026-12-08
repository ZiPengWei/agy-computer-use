@echo off
setlocal
set "PLUGIN_ROOT=%~dp0.."
set "COMPUTER_USE_ROOT=%PLUGIN_ROOT%"

if defined COMPUTER_USE_BIN if exist "%COMPUTER_USE_BIN%" (
  "%COMPUTER_USE_BIN%" cli %*
  exit /b %ERRORLEVEL%
)
if exist "%PLUGIN_ROOT%\bin\win32-x64\computer-use.exe" (
  "%PLUGIN_ROOT%\bin\win32-x64\computer-use.exe" cli %*
  exit /b %ERRORLEVEL%
)
if exist "%PLUGIN_ROOT%\bin\computer-use.exe" (
  "%PLUGIN_ROOT%\bin\computer-use.exe" cli %*
  exit /b %ERRORLEVEL%
)
if exist "%PLUGIN_ROOT%\target\release\computer-use.exe" (
  "%PLUGIN_ROOT%\target\release\computer-use.exe" cli %*
  exit /b %ERRORLEVEL%
)
echo Error: Native computer-use.exe not found. Re-run install.ps1 or download computer-use-plugin.zip from GitHub Releases. 1>&2
exit /b 1
