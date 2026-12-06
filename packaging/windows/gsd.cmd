@echo off
rem float-ai-ui gsd shim (installed by the Windows installer)
rem `gsd` opens the current folder as a workspace, `gsd <folder>` that folder.
if "%~1"=="workspace" goto workspace
if "%~1"=="t" goto tab
if "%~1"=="a" goto tab
start "" "%~dp0..\float-ai-ui.exe" --cwd %*
exit /b %errorlevel%
:workspace
"%~dp0..\float-ai-ui.exe" %*
exit /b %errorlevel%
:tab
"%~dp0..\float-ai-ui.exe" --tab %*
exit /b %errorlevel%
