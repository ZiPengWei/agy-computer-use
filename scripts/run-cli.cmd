@echo off
setlocal
set "PLUGIN_ROOT=%~dp0.."
cd /d "%PLUGIN_ROOT%"
set "PYTHONPATH=%PLUGIN_ROOT%;%PYTHONPATH%"
set "SAVED_PY="
if exist "%PLUGIN_ROOT%\.python-bin" (
  set /p SAVED_PY=<"%PLUGIN_ROOT%\.python-bin"
)
if defined COMPUTER_USE_PYTHON (
  "%COMPUTER_USE_PYTHON%" -m computer_use.cli %*
  exit /b %ERRORLEVEL%
)
if defined SAVED_PY if exist "%SAVED_PY%" (
  "%SAVED_PY%" -m computer_use.cli %*
  exit /b %ERRORLEVEL%
)
if exist "%PLUGIN_ROOT%\.venv\Scripts\python.exe" (
  "%PLUGIN_ROOT%\.venv\Scripts\python.exe" -m computer_use.cli %*
  exit /b %ERRORLEVEL%
)
where py >nul 2>nul
if %ERRORLEVEL%==0 (
  py -3 -m computer_use.cli %*
  exit /b %ERRORLEVEL%
)
python -m computer_use.cli %*
