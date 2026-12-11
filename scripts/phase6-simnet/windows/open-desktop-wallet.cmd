@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Opens the bundled desktop wallet pointed at the seed node.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 owner.py wallet) else (python owner.py wallet)
timeout /t 5
