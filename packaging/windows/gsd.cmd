@echo off
rem batrix-ai gsd shim (installed by the Windows installer)
rem `gsd` opens the current folder as a workspace, `gsd <folder>` that folder.
if "%~1"=="workspace" goto workspace
if "%~1"=="t" goto tab
if "%~1"=="a" goto tab
start "" "%~dp0..\batrix-ai.exe" --cwd %*
exit /b %errorlevel%
:workspace
"%~dp0..\batrix-ai.exe" %*
exit /b %errorlevel%
:tab
"%~dp0..\batrix-ai.exe" --tab %*
exit /b %errorlevel%
