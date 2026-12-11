@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Starts 3 nodes and the miner. Ctrl+C in this window stops everything cleanly.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py run %*) else (python owner.py run %*)
pause
