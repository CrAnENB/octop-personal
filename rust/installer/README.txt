Octop (Rust control plane) - Windows package
============================================

Contents
--------
  octop-api.exe    HTTP API + dashboard host (axum). Default: http://127.0.0.1:8088/
  octop-rs.exe     CLI exposing migrated Octop core primitives (octop-rs --help)
  dashboard\       Built dashboard SPA (served by octop-api.exe)
  start-octop.cmd  Launcher: sets OCTOP_HOME/OCTOP_PORT and starts octop-api.exe

Data directory
--------------
Default: %USERPROFILE%\.octop  (override with the OCTOP_HOME environment variable)
  config.json      optional runtime config (see octop.example.json in the project)
  env              global environment variables edited from the dashboard
  octop.db         SQLite control-plane database

Notes
-----
  * First run: create the initial admin account from the setup flow in the
    dashboard, or use the CLI/API endpoints already migrated (see the project's
    rust/MIGRATION_STATUS.md for which routes are available in this build).
  * Only a subset of the original Python routes/domains is migrated so far;
    pages backed by unmigrated APIs return 404.
  * Uninstalling removes the program files only; %USERPROFILE%\.octop is kept.

Command line
------------
  octop-api.exe [--config FILE] [--db FILE] [--host H] [--port P] [--dashboard-dir DIR]

Uninstall
---------
  Settings > Apps > Octop > Uninstall, or run unins000.exe in the install folder.
