@echo off
rem Registers opentag-engine as a Windows service (automatic start, LocalService) and starts it.
rem Run from an elevated prompt, from the folder the zip was extracted to: the service keeps using
rem this copy of opentag-engine.exe, so extract it somewhere permanent first (for example
rem C:\Program Files\OpenTag).
rem Options: install-service.cmd --account NetworkService   (or LocalSystem, or DOMAIN\user --password ...)
"%~dp0opentag-engine.exe" service install %* || exit /b 1
"%~dp0opentag-engine.exe" service start || exit /b 1
echo.
echo Web UI: http://127.0.0.1:8080/    Config: %ProgramData%\opentag\config
