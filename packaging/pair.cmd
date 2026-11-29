@echo off
setlocal
set "AUDIOBRIDGE=%~dp0audiobridge.exe"
if not exist "%AUDIOBRIDGE%" (
    echo audiobridge.exe was not found next to pair.cmd.
    if "%AUDIOBRIDGE_NO_PAUSE%"=="" pause
    exit /b 1
)
"%AUDIOBRIDGE%" pair
if errorlevel 1 (
    echo.
    echo Could not read the pairing token. Start AudioBridge first:
    echo   audiobridge --static-token --mode balanced
)
if "%AUDIOBRIDGE_NO_PAUSE%"=="" pause
