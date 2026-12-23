opentag engine, portable Windows package
========================================

Run in a terminal (no installation, stops with Ctrl+C):

    opentag-engine.exe run --config example-config

Then open http://127.0.0.1:8080/ui/ in a browser on this computer. The first time it asks for a user
name and a password for you, the first admin.

Install as a Windows service (elevated prompt, from this folder; extract the zip to a permanent
place first, the service keeps using this opentag-engine.exe):

    install-service.cmd

  - the service is called opentag-engine, starts with Windows, restarts after a failure and runs
    as NT AUTHORITY\LocalService (--account NetworkService | LocalSystem | DOMAIN\user)
  - config:  %ProgramData%\opentag\config   (a starter project is created if there is none)
  - data:    %ProgramData%\opentag\data     (store-and-forward outbox, alarms)
  - logs:    %ProgramData%\opentag\logs\opentag-engine.log, and the Application event log
  - secrets: %ProgramData%\opentag\opentag.env  (KEY=VALUE lines, for example OPENTAG_MQTT_PASSWORD=...)
  - web UI and API: http://127.0.0.1:8080/ui/   (the first time it asks for the first admin, as above)

User accounts from the command line (elevated prompt), also for a forgotten password:

    opentag-engine.exe user add anna --role admin --config C:\ProgramData\opentag\config
    opentag-engine.exe user password anna --config C:\ProgramData\opentag\config

Control:  opentag-engine.exe service start | stop | status      (or services.msc, sc.exe)
Remove:   uninstall-service.cmd   (the data in %ProgramData%\opentag stays)

Documentation: docs/install.md, docs/configuration/users.md and docs/deployment.md in the repository,
https://github.com/openscada-projects/OpenTag
