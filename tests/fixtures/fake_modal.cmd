@echo off
where python >nul 2>nul && (python "%~dp0fake_modal.py" %* & exit /b %errorlevel%)
python3 "%~dp0fake_modal.py" %*
