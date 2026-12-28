// SPDX-License-Identifier: GPL-3.0-only
//! Daemon service installer — installs the OS-level service for the daemon.

use std::path::PathBuf;

use anyhow::Context as _;

#[allow(dead_code)]
pub enum InstallResult {
    Installed,
    AlreadyInstalled,
    Updated,
}

#[derive(Debug)]
pub struct ServiceInstaller {
    pub binary_path: PathBuf,
    pub service_name: String,
    // Used by macOS/Linux service templates. Windows service install path does
    // not currently consume this value directly.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub daemon_addr: String,
}

impl ServiceInstaller {
    pub fn new(binary_path: PathBuf) -> Self {
        Self {
            binary_path,
            service_name: "com.skill.daemon".to_string(),
            daemon_addr: "127.0.0.1:18444".to_string(),
        }
    }

    pub fn install(&self) -> anyhow::Result<InstallResult> {
        #[cfg(target_os = "macos")]
        return self.install_launchagent();

        #[cfg(target_os = "linux")]
        return self.install_systemd_user();

        #[cfg(target_os = "windows")]
        return self.install_windows_service();

        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        anyhow::bail!("unsupported platform")
    }

    pub fn uninstall(&self) -> anyhow::Result<()> {
        #[cfg(target_os = "macos")]
        return self.uninstall_launchagent();

        #[cfg(target_os = "linux")]
        return self.uninstall_systemd_user();

        #[cfg(target_os = "windows")]
        return self.uninstall_windows_service();

        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        anyhow::bail!("unsupported platform")
    }

    pub fn status(&self) -> ServiceStatus {
        #[cfg(target_os = "macos")]
        return self.status_launchagent();

        #[cfg(target_os = "linux")]
        return self.status_systemd_user();

        #[cfg(target_os = "windows")]
        return self.status_windows_service();

        #[allow(unreachable_code)]
        ServiceStatus::Unknown
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceStatus {
    Running,
    Stopped,
    NotInstalled,
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_new_sets_defaults() {
        let s = ServiceInstaller::new(PathBuf::from("/tmp/skill-daemon"));
        assert_eq!(s.service_name, "com.skill.daemon");
        assert_eq!(s.daemon_addr, "127.0.0.1:18444");
    }

    #[test]
    fn service_status_serializes_snake_case() {
        let v = serde_json::to_value(ServiceStatus::NotInstalled).unwrap();
        assert_eq!(v, serde_json::json!("not_installed"));
    }
}

// ── macOS LaunchAgent ─────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
impl ServiceInstaller {
    fn plist_path(&self) -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", self.service_name))
    }

    fn log_dir(&self) -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("Library/Logs/NeuroSkill")
    }

    fn plist_content(&self) -> String {
        let log_dir = self.log_dir();
        let stdout_log = log_dir.join("skill-daemon.out.log");
        let stderr_log = log_dir.join("skill-daemon.err.log");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{binary}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{stdout_log}</string>
  <key>StandardErrorPath</key>
  <string>{stderr_log}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>SKILL_DAEMON_ADDR</key>
    <string>{addr}</string>
  </dict>
</dict>
</plist>
"#,
            label = self.service_name,
            binary = self.binary_path.display(),
            stdout_log = stdout_log.display(),
            stderr_log = stderr_log.display(),
            addr = self.daemon_addr,
        )
    }

    fn install_launchagent(&self) -> anyhow::Result<InstallResult> {
        let plist = self.plist_path();
        let new_content = self.plist_content();

        // If the plist already exists and the binary path hasn't changed,
        // skip writing and loading — the service is already installed.
        if plist.exists() {
            let existing = std::fs::read_to_string(&plist).unwrap_or_default();
            let binary_str = format!("<string>{}</string>", self.binary_path.display());
            if existing.contains(&binary_str) {
                return Ok(InstallResult::AlreadyInstalled);
            }
        }

        if let Some(parent) = plist.parent() {
            std::fs::create_dir_all(parent).context("create LaunchAgents dir")?;
        }
        std::fs::create_dir_all(self.log_dir()).context("create log dir")?;

        let already = plist.exists();
        std::fs::write(&plist, new_content).context("write plist")?;

        std::process::Command::new("launchctl")
            .args(["load", "-w", plist.to_str().unwrap_or("")])
            .output()
            .context("launchctl load")?;

        Ok(if already {
            InstallResult::Updated
        } else {
            InstallResult::Installed
        })
    }

    fn uninstall_launchagent(&self) -> anyhow::Result<()> {
        let plist = self.plist_path();
        if plist.exists() {
            std::process::Command::new("launchctl")
                .args(["unload", "-w", plist.to_str().unwrap_or("")])
                .output()
                .context("launchctl unload")?;
            std::fs::remove_file(&plist).context("remove plist")?;
        }
        Ok(())
    }

    fn status_launchagent(&self) -> ServiceStatus {
        let out = std::process::Command::new("launchctl")
            .args(["list", &self.service_name])
            .output();
        match out {
            Ok(o) if o.status.success() => ServiceStatus::Running,
            Ok(_) => {
                if self.plist_path().exists() {
                    ServiceStatus::Stopped
                } else {
                    ServiceStatus::NotInstalled
                }
            }
            Err(_) => ServiceStatus::Unknown,
        }
    }
}

// ── Linux systemd --user ──────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
impl ServiceInstaller {
    fn unit_path(&self) -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("systemd/user")
            .join(format!("{}.service", self.service_name))
    }

    fn unit_content(&self) -> String {
        format!(
            "[Unit]\nDescription=Skill Daemon\nAfter=network.target\n\n\
             [Service]\nType=simple\nExecStart={binary}\nRestart=on-failure\nRestartSec=2\n\
             Environment=SKILL_DAEMON_ADDR={addr}\n\n[Install]\nWantedBy=default.target\n",
            binary = self.binary_path.display(),
            addr = self.daemon_addr,
        )
    }

    fn install_systemd_user(&self) -> anyhow::Result<InstallResult> {
        let unit = self.unit_path();
        let already = unit.exists();
        if let Some(p) = unit.parent() {
            std::fs::create_dir_all(p).context("create systemd/user dir")?;
        }
        std::fs::write(&unit, self.unit_content()).context("write unit file")?;
        std::process::Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output()
            .context("systemctl daemon-reload")?;
        std::process::Command::new("systemctl")
            .args(["--user", "enable", "--now", &self.service_name])
            .output()
            .context("systemctl enable")?;
        Ok(if already {
            InstallResult::Updated
        } else {
            InstallResult::Installed
        })
    }

    fn uninstall_systemd_user(&self) -> anyhow::Result<()> {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "disable", "--now", &self.service_name])
            .output();
        let _ = std::fs::remove_file(self.unit_path());
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output();
        Ok(())
    }

    fn status_systemd_user(&self) -> ServiceStatus {
        let out = std::process::Command::new("systemctl")
            .args(["--user", "is-active", &self.service_name])
            .output();
        match out {
            Ok(o) if o.stdout.starts_with(b"active") => ServiceStatus::Running,
            Ok(_) => {
                if self.unit_path().exists() {
                    ServiceStatus::Stopped
                } else {
                    ServiceStatus::NotInstalled
                }
            }
            Err(_) => ServiceStatus::Unknown,
        }
    }
}

// ── Windows Service ───────────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
impl ServiceInstaller {
    fn install_windows_service(&self) -> anyhow::Result<InstallResult> {
        let bin = self
            .binary_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid binary path"))?;
        let status = self.status_windows_service();
        let already = !matches!(status, ServiceStatus::NotInstalled);

        if already {
            let _ = skill_constants::background_command("sc.exe")
                .args(["stop", &self.service_name])
                .output();
            let _ = skill_constants::background_command("sc.exe")
                .args(["delete", &self.service_name])
                .output();
        }

        skill_constants::background_command("sc.exe")
            .args(["create", &self.service_name, &format!("binPath= {bin}"), "start= auto"])
            .output()
            .context("sc create")?;

        skill_constants::background_command("sc.exe")
            .args([
                "failure",
                &self.service_name,
                "reset= 86400",
                "actions= restart/5000/restart/5000/restart/5000",
            ])
            .output()
            .context("sc failure")?;

        skill_constants::background_command("sc.exe")
            .args(["start", &self.service_name])
            .output()
            .context("sc start")?;

        Ok(if already {
            InstallResult::Updated
        } else {
            InstallResult::Installed
        })
    }

    fn uninstall_windows_service(&self) -> anyhow::Result<()> {
        let _ = skill_constants::background_command("sc.exe")
            .args(["stop", &self.service_name])
            .output();
        skill_constants::background_command("sc.exe")
            .args(["delete", &self.service_name])
            .output()
            .context("sc delete")?;
        Ok(())
    }

    fn status_windows_service(&self) -> ServiceStatus {
        let out = skill_constants::background_command("sc.exe")
            .args(["query", &self.service_name])
            .output();
        match out {
            Ok(o) => {
                let s = String::from_utf8_lossy(&o.stdout);
                if s.contains("RUNNING") {
                    ServiceStatus::Running
                } else if s.contains("STOPPED") || s.contains("START_PENDING") {
                    ServiceStatus::Stopped
                } else if !o.status.success() {
                    ServiceStatus::NotInstalled
                } else {
                    ServiceStatus::Unknown
                }
            }
            Err(_) => ServiceStatus::Unknown,
        }
    }
}
