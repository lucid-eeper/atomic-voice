@echo off
rem Console version (the window app is voice.exe). Starts Voice with the usual settings: Scarlett mic -> processing -> VB-Cable,
rem DeepFilterNet3 Low Latency noise suppression, and "listen to myself" on the Scarlett headphones.
rem Edit the line below to change defaults. Type `help` in the window for live commands.
cd /d "%~dp0"
voice-cli.exe run --ns fast --preset natural --monitor "scarlett|focusrite"
pause
