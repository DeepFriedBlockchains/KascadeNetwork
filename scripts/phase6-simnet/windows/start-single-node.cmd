@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Starts only the seed node and the miner.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py run --nodes 1 %*) else (python owner.py run --nodes 1 %*)
pause
