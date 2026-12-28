### Bugfixes

- **Windows: no console window beside the app.** The release build is a GUI program again, as the Tauri shell was. 0.1.5-rc.4 and rc.5 opened a console that showed the engine's log, and closing it quit the app. Started from cmd or PowerShell, `neuroskill.exe --help` and `--snapshot` still print to that terminal. Helper programs the app runs (`git`, `reg`, `icacls`, `sc.exe`, `taskkill`, `netstat`, PowerShell for clipboard images, `npm` and editor CLIs for the extensions) open no window of their own.
