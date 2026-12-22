@echo off
rem Stops and removes the service. %ProgramData%\opentag (config, outbox, logs) stays.
"%~dp0opentag-engine.exe" service uninstall
