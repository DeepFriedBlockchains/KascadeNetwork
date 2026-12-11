@echo off
rem KASCADE KRN demo - TEST ONLY. Private in-process Simnet: no network, no ports, no keys, no value.
rem Opens the interactive krn^> prompt. Type help for the commands. Extra arguments are passed on,
rem for example: krn-demo.cmd --profile approved
cd /d "%~dp0"
if not exist "bin\kcade-krn-demo.exe" (
  echo bin\kcade-krn-demo.exe is not in this package. See KRN_OPERATOR_GUIDE.md.
  pause
  exit /b 1
)
"bin\kcade-krn-demo.exe" %*
pause
