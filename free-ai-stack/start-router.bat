@echo off
rem One-click launcher for the OSminiAI free-stack router (LiteLLM) on 127.0.0.1:4000
rem Double-click this file. Close the window or press Ctrl+C to stop the router.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0router\start-local.ps1"
if errorlevel 1 pause
