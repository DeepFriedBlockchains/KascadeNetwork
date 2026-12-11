@echo off
rem KASCADE KRN demo - TEST ONLY. Runs the scripted lifecycle: register, activate, uptime,
rem rewards, offline past the grace, return, unbond, release, then the 29B issuance check.
cd /d "%~dp0"
if not exist "bin\kcade-krn-demo.exe" (
  echo bin\kcade-krn-demo.exe is not in this package. See KRN_OPERATOR_GUIDE.md.
  pause
  exit /b 1
)
"bin\kcade-krn-demo.exe" %* walkthrough
if errorlevel 1 (echo. & echo The walkthrough reported a failure. See the lines above.) else (echo. & echo Walkthrough finished: all checks passed.)
pause
