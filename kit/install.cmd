@echo off
rem batrix one-click installer for Windows: double-click this file.
rem It downloads and runs install.ps1 with Windows PowerShell, then waits so you can read the result.
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072; irm https://raw.githubusercontent.com/FloatBatti/batrix-ai/main/kit/install.ps1 | iex"
echo.
pause
endlocal
