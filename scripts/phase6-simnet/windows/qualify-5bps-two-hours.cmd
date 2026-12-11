@echo off
rem KASCADE private Simnet MVP - TEST ONLY. Two-hour 5 BPS qualification on this computer.
rem Stop any running network first. Takes about three hours including warm-up. Evidence goes to qualification-evidence.
cd /d "%~dp0"
where py >nul 2>nul
if %errorlevel%==0 (py -3 sustained_rate.py . qualification-evidence %*) else (python sustained_rate.py . qualification-evidence %*)
pause
