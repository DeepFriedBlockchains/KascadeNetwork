@echo off
rem KASCADE private Simnet - TEST ONLY. Runs kascade.ps1 with the built-in Windows PowerShell.
setlocal
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0kascade.ps1" %*
set "rc=%ERRORLEVEL%"
if "%~1"=="" pause
exit /b %rc%
