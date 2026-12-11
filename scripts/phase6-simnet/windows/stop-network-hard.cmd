@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Hard-stops processes left by a closed network window.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py stop) else (python owner.py stop)
pause
