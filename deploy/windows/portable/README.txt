opencap engine, portable Windows package
========================================

Run in a terminal (no installation, stops with Ctrl+C):

    opencap-engine.exe run --config example-config

Install as a Windows service (elevated prompt, from this folder; extract the zip to a permanent
place first, the service keeps using this opencap-engine.exe):

    install-service.cmd

  - the service is called opencap-engine, starts with Windows, restarts after a failure and runs
    as NT AUTHORITY\LocalService (--account NetworkService | LocalSystem | DOMAIN\user)
  - config:  %ProgramData%\opencap\config   (a starter project is created if there is none)
  - data:    %ProgramData%\opencap\data     (store-and-forward outbox, alarms)
  - logs:    %ProgramData%\opencap\logs\opencap-engine.log, and the Application event log
  - secrets: %ProgramData%\opencap\opencap.env  (KEY=VALUE lines, for example OPENCAP_API_TOKEN=...)
  - web UI and API: http://127.0.0.1:8080/

Control:  opencap-engine.exe service start | stop | status      (or services.msc, sc.exe)
Remove:   uninstall-service.cmd   (the data in %ProgramData%\opencap stays)

Documentation: docs/install.md and docs/deployment.md in the repository,
https://github.com/openscada-projects/OpenTag
