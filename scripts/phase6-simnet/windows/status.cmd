@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Shows one status line per node.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py status) else (python owner.py status)
pause
