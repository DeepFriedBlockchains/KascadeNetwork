@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Creates disposable keys A and B.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py keys %*) else (python owner.py keys %*)
pause
