@echo off
rem Phase 0: measures how much delay VB-Cable adds on this PC.
cd /d "%~dp0"
voice-cli.exe measure-cable --clicks 20
pause
