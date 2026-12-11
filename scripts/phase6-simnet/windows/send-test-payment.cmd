@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Pays 10 test KCADE from A to B and waits for settlement.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py send %*) else (python owner.py send %*)
pause
