//! LAN exposure settings and the dedicated Windows firewall rule.

use crate::{config::Config, docker::{self, DockerClient}, error::{AppError, AppResult}, jobs::JobLog};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
}

fn settings_path(cfg: &Config) -> std::path::PathBuf {
    cfg.data_dir.join("network.json")
}

pub fn load(cfg: &Config) -> Result<Option<Settings>> {
    match std::fs::read_to_string(settings_path(cfg)) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).context("invalid network settings")?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save(cfg: &Config, settings: Option<Settings>) -> Result<()> {
    let path = settings_path(cfg);
    if let Some(settings) = settings {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(&settings)?)?;
        std::fs::rename(tmp, path)?;
    } else if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub fn bind_address(cfg: &Config) -> Result<String> {
    Ok(select_bind(load(cfg)?, std::env::var("LDP_BIND").ok()))
}

fn select_bind(settings: Option<Settings>, legacy: Option<String>) -> String {
    match settings {
        Some(Settings { enabled: true }) => "0.0.0.0".into(),
        Some(Settings { enabled: false }) => "127.0.0.1".into(),
        None => legacy.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "127.0.0.1".into()),
    }
}

#[cfg(windows)]
fn firewall_script(enabled: bool) -> String {
    let operation = if enabled {
        r#"
if ($null -ne $rule) {
    Remove-NetFirewallRule -InputObject $rule -ErrorAction Stop
}
New-NetFirewallRule -Name $name -DisplayName 'WebDock Dev - LAN websites' -Description $marker -Direction Inbound -Action Allow -Enabled True -Profile Private,Domain -Protocol TCP -LocalPort 80,443 -RemoteAddress LocalSubnet -ErrorAction Stop | Out-Null
"#
    } else {
        r#"
if ($null -ne $rule) {
    Remove-NetFirewallRule -InputObject $rule -ErrorAction Stop
}
"#
    };
    format!(r#"
$ErrorActionPreference = 'Stop'
try {{
    $name = 'WebDockDev-LAN-Sites-8cb83f33'
    $marker = 'Managed by WebDock Dev LAN settings'
    $rule = Get-NetFirewallRule -PolicyStore PersistentStore -ErrorAction Stop | Where-Object {{ $_.Name -eq $name }}
    if ($null -ne $rule -and $rule.Description -ne $marker) {{
        exit 20
    }}
    {operation}
    exit 0
}} catch {{
    exit 1
}}
"#)
}

#[cfg(windows)]
fn set_firewall(enabled: bool) -> Result<()> {
    let script = firewall_script(enabled).replace('\'', "''");
    let launcher = format!(
        "$ErrorActionPreference='Stop'; $s='{script}'; $e=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($s)); try {{ $p=Start-Process -FilePath \"$env:SystemRoot\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -ArgumentList \"-NoProfile -NonInteractive -EncodedCommand $e\" -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode }} catch {{ exit 1 }}"
    );
    let executable = std::path::PathBuf::from(std::env::var_os("SystemRoot").context("SystemRoot is not set")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let status = crate::proc::quiet(std::process::Command::new(executable).args(["-NoProfile", "-NonInteractive", "-Command", &launcher])).status()?;
    if !status.success() {
        if status.code() == Some(20) {
            anyhow::bail!("a firewall rule with the WebDock Dev rule name exists but is not managed by WebDock Dev; it was not changed");
        }
        anyhow::bail!("Windows firewall update failed or administrator permission was denied. Check Windows Firewall and try again.");
    }
    Ok(())
}

#[cfg(not(windows))]
fn set_firewall(_enabled: bool) -> Result<()> {
    anyhow::bail!("automatic firewall management is only supported on Windows")
}

async fn update_proxy(cfg: &Config, docker: &DockerClient, log: &JobLog) -> AppResult<()> {
    if let Some((running, _)) = docker.proxy_network_state(cfg).await? {
        log.push("Recreating the website proxy with the selected network binding...");
        if running {
            docker::compose(cfg, &["up", "-d", "--no-deps", "proxy"], log).await?;
        } else {
            docker::compose(cfg, &["create", "proxy"], log).await?;
        }
        match docker.proxy_network_state(cfg).await? {
            Some((actual_running, true)) if actual_running == running => {}
            _ => return Err(AppError::Internal(anyhow::anyhow!("proxy binding or running state did not match the requested configuration"))),
        }
    }
    Ok(())
}

pub async fn apply(cfg: &Config, docker: &DockerClient, settings: Settings, log: &JobLog) -> AppResult<()> {
    if !cfg!(windows) {
        return Err(AppError::BadRequest("automatic firewall management is only supported on Windows".into()));
    }
    docker.ensure_docker_ready(log).await?;
    if !settings.enabled {
        crate::cert::share::revoke(cfg, docker).await?;
    }
    let previous = load(cfg)?;
    if settings.enabled {
        log.push("Allowing website ports 80 and 443 from the local subnet (Windows may request administrator permission)...");
        tokio::task::spawn_blocking(|| set_firewall(true)).await.map_err(anyhow::Error::from)??;
    }
    if let Err(e) = save(cfg, Some(settings)) {
        if settings.enabled && !previous.is_some_and(|p| p.enabled) {
            if let Err(rollback) = tokio::task::spawn_blocking(|| set_firewall(false)).await.map_err(anyhow::Error::from)? {
                return Err(AppError::Internal(anyhow::anyhow!("could not save network settings: {e}; firewall rollback failed: {rollback}")));
            }
        }
        return Err(e.into());
    }
    if let Err(e) = update_proxy(cfg, docker, log).await {
        let restore = async {
            save(cfg, previous)?;
            update_proxy(cfg, docker, log).await?;
            if settings.enabled && !previous.is_some_and(|p| p.enabled) {
                tokio::task::spawn_blocking(|| set_firewall(false)).await.map_err(anyhow::Error::from)??;
            }
            Ok::<(), AppError>(())
        }.await;
        if let Err(rollback) = restore {
            return Err(AppError::Internal(anyhow::anyhow!("network change failed: {e}; rollback failed: {rollback}")));
        }
        return Err(e);
    }
    if !settings.enabled {
        log.push("Removing the WebDock Dev LAN firewall rule (Windows may request administrator permission)...");
        tokio::task::spawn_blocking(|| set_firewall(false)).await.map_err(anyhow::Error::from)?
            .context("website proxy is bound to localhost, but the firewall rule may remain; save disabled settings again to retry")?;
    }
    log.push(if settings.enabled { "LAN access enabled." } else { "LAN access disabled; website ports are bound to localhost." });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_override_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config { port: 9000, data_dir: dir.path().into(), sites_dir: dir.path().join("sites"), hosts_path: dir.path().join("hosts") };
        assert_eq!(load(&cfg).unwrap(), None);
        save(&cfg, Some(Settings { enabled: true })).unwrap();
        assert_eq!(bind_address(&cfg).unwrap(), "0.0.0.0");
        save(&cfg, Some(Settings { enabled: false })).unwrap();
        assert_eq!(bind_address(&cfg).unwrap(), "127.0.0.1");
        save(&cfg, None).unwrap();
        assert_eq!(load(&cfg).unwrap(), None);
        std::fs::write(settings_path(&cfg), "invalid").unwrap();
        assert!(bind_address(&cfg).is_err());
        assert_eq!(select_bind(None, None), "127.0.0.1");
        assert_eq!(select_bind(None, Some("0.0.0.0".into())), "0.0.0.0");
        assert_eq!(select_bind(Some(Settings { enabled: false }), Some("0.0.0.0".into())), "127.0.0.1");
    }

    #[cfg(windows)]
    #[test]
    fn firewall_rule_is_scoped_and_reversible() {
        let enable = firewall_script(true);
        let disable = firewall_script(false);
        assert!(enable.contains("-Profile Private,Domain -Protocol TCP -LocalPort 80,443 -RemoteAddress LocalSubnet"));
        assert!(enable.contains("New-NetFirewallRule"));
        assert!(!disable.contains("New-NetFirewallRule"));
        assert!(disable.contains("Remove-NetFirewallRule -InputObject $rule"));
        assert!(disable.contains("$rule.Description -ne $marker"));
    }

    #[cfg(windows)]
    #[test]
    fn firewall_scripts_parse_without_execution() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        for enabled in [true, false] {
            let mut child = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", "$s=[Console]::In.ReadToEnd(); $tokens=$null; $errors=$null; [System.Management.Automation.Language.Parser]::ParseInput($s,[ref]$tokens,[ref]$errors) | Out-Null; if ($errors.Count) { $errors | Out-String | Write-Error; exit 1 }"])
                .stdin(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(firewall_script(enabled).as_bytes()).unwrap();
            assert!(child.wait().unwrap().success());
        }
    }

    #[cfg(windows)]
    #[test]
    fn firewall_commands_only_touch_the_managed_rule() {
        use std::process::Command;
        for (enabled, existing, expected, success) in [
            (true, "none", "NEW", true),
            (true, "managed", "REMOVE\nNEW", true),
            (false, "managed", "REMOVE", true),
            (false, "none", "", true),
            (false, "foreign", "", false),
            (true, "foreign", "", false),
        ] {
            let description = if existing == "managed" { "Managed by WebDock Dev LAN settings" } else { "another application" };
            let object = if existing == "none" { String::new() } else {
                format!("[pscustomobject]@{{ Name='WebDockDev-LAN-Sites-8cb83f33'; Description='{description}' }}")
            };
            let harness = format!(r#"
function Get-NetFirewallRule {{ {object} }}
function Remove-NetFirewallRule {{ [Console]::WriteLine('REMOVE') }}
function New-NetFirewallRule {{ [Console]::WriteLine('NEW') }}
{}"#, firewall_script(enabled));
            let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &harness]).output().unwrap();
            assert_eq!(output.status.success(), success, "enabled={enabled}, existing={existing}");
            assert_eq!(String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n").trim(), expected);
        }
    }
}
