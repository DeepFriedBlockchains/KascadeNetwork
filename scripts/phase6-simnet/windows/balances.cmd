@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Shows the balances of test keys A and B.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py balance) else (python owner.py balance)
pause
