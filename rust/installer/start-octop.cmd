@echo off
setlocal
set "APP_DIR=%~dp0"
if "%OCTOP_HOME%"=="" set "OCTOP_HOME=%USERPROFILE%\.octop"
if "%OCTOP_PORT%"=="" set "OCTOP_PORT=8088"
echo Octop API: http://127.0.0.1:%OCTOP_PORT%/
echo Data directory: %OCTOP_HOME%
echo Press Ctrl+C to stop the server.
"%APP_DIR%octop-api.exe" --host 127.0.0.1 --port %OCTOP_PORT% --dashboard-dir "%APP_DIR%dashboard" %*
