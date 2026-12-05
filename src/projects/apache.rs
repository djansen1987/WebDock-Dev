//! Apache configuration for site-level .htaccess and PHP-FPM.

use crate::config::{php_container, Config};
use crate::projects::{self, Project};
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Modules {
    pub rewrite: bool,
    pub headers: bool,
    pub expires: bool,
    pub deflate: bool,
    pub include: bool,
}

impl Default for Modules {
    fn default() -> Self {
        Self { rewrite: true, headers: true, expires: true, deflate: true, include: true }
    }
}

pub fn load_modules(cfg: &Config) -> Result<Modules> {
    match std::fs::read_to_string(cfg.data_dir.join("apache-modules.json")) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Modules::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save_modules(cfg: &Config, modules: &Modules) -> Result<()> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    let path = cfg.data_dir.join("apache-modules.json");
    let tmp = cfg.data_dir.join("apache-modules.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(modules)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub fn render(projects: &[Project], modules: &Modules) -> String {
    let mut conf = String::from(r#"ServerRoot "/usr/local/apache2"
Listen 8080
ServerName localhost
LoadModule mpm_event_module modules/mod_mpm_event.so
LoadModule unixd_module modules/mod_unixd.so
LoadModule authn_core_module modules/mod_authn_core.so
LoadModule authz_core_module modules/mod_authz_core.so
LoadModule authz_host_module modules/mod_authz_host.so
LoadModule authz_user_module modules/mod_authz_user.so
LoadModule authn_file_module modules/mod_authn_file.so
LoadModule auth_basic_module modules/mod_auth_basic.so
LoadModule access_compat_module modules/mod_access_compat.so
LoadModule dir_module modules/mod_dir.so
LoadModule mime_module modules/mod_mime.so
LoadModule log_config_module modules/mod_log_config.so
LoadModule alias_module modules/mod_alias.so
LoadModule env_module modules/mod_env.so
LoadModule setenvif_module modules/mod_setenvif.so
LoadModule filter_module modules/mod_filter.so
LoadModule proxy_module modules/mod_proxy.so
LoadModule proxy_fcgi_module modules/mod_proxy_fcgi.so
User daemon
Group daemon
TypesConfig conf/mime.types
ErrorLog /proc/self/fd/2
LogLevel warn
CustomLog /proc/self/fd/1 common
DirectoryIndex index.php index.html
<Directory />
    AllowOverride None
    Require all denied
</Directory>
<FilesMatch "^\.">
    Require all denied
</FilesMatch>
<DirectoryMatch "(^|/)\.(?!well-known(/|$))">
    Require all denied
</DirectoryMatch>
"#);
    for (enabled, module) in [
        (modules.rewrite, "rewrite"),
        (modules.headers, "headers"),
        (modules.expires, "expires"),
        (modules.deflate, "deflate"),
        (modules.include, "include"),
    ] {
        if enabled {
            conf.push_str(&format!("LoadModule {module}_module modules/mod_{module}.so\n"));
        }
    }
    for p in projects.iter().filter(|p| p.enabled) {
        let root = if p.docroot.is_empty() { projects::container_dir(p) } else { format!("{}/{}", projects::container_dir(p), p.docroot) };
        let php = php_container(&p.php_version);
        conf.push_str(&format!(r#"
<VirtualHost *:8080>
    ServerName {domain}
    ServerAlias *.{domain}
    DocumentRoot "{root}"
    SetEnvIf X-Forwarded-Proto "^https$" HTTPS=on
    <Directory "{root}">
        Options FollowSymLinks Includes
        AllowOverride All
        Require all granted
        FallbackResource /index.php
    </Directory>
    <FilesMatch "\.php$">
        SetHandler "proxy:fcgi://{php}:9000"
    </FilesMatch>
</VirtualHost>
"#, domain = p.domain));
    }
    conf
}

pub fn write(cfg: &Config, projects: &[Project], modules: &Modules) -> Result<()> {
    let dir = cfg.data_dir.join("apache");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("httpd.conf"), render(projects, modules))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_project_configuration() {
        let p = Project { name: "site".into(), domain: "site.test".into(), php_version: "8.3".into(),
            db_name: None, docroot: "public".into(), ssl: true, enabled: true, custom_path: None };
        let mut m = Modules::default();
        let conf = render(&[p.clone()], &m);
        assert!(conf.contains("LoadModule rewrite_module"));
        assert!(conf.contains("AllowOverride All"));
        assert!(conf.contains("DocumentRoot \"/var/www/site/public\""));
        assert!(conf.contains("proxy:fcgi://ldp-php83:9000"));
        m.rewrite = false;
        assert!(!render(&[p], &m).contains("LoadModule rewrite_module"));
    }

    #[test]
    fn module_settings_roundtrip_and_reject_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config { port: 9000, data_dir: dir.path().into(), sites_dir: dir.path().join("sites"), hosts_path: dir.path().join("hosts") };
        assert_eq!(load_modules(&cfg).unwrap(), Modules::default());
        let modules = Modules { rewrite: false, ..Modules::default() };
        save_modules(&cfg, &modules).unwrap();
        assert_eq!(load_modules(&cfg).unwrap(), modules);
        save_modules(&cfg, &Modules::default()).unwrap();
        assert_eq!(load_modules(&cfg).unwrap(), Modules::default());
        assert!(serde_json::from_str::<Modules>(r#"{"unknown":true}"#).is_err());
    }

    #[test]
    fn integration_fixture() {
        let Some(dir) = std::env::var_os("WEBDOCK_APACHE_TEST_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let p = Project { name: "site".into(), domain: "site.test".into(), php_version: "8.3".into(),
            db_name: None, docroot: "".into(), ssl: true, enabled: true, custom_path: None };
        std::fs::create_dir_all(dir.join("apache")).unwrap();
        std::fs::create_dir_all(dir.join("nginx")).unwrap();
        std::fs::create_dir_all(dir.join("certs")).unwrap();
        std::fs::write(dir.join("apache").join("httpd.conf"), render(&[p.clone()], &Modules::default())).unwrap();
        std::fs::write(dir.join("nginx").join("site.conf"), crate::projects::nginx::render_vhost(&p, true)).unwrap();
        let ck = rcgen::generate_simple_self_signed(vec!["site.test".into()]).unwrap();
        std::fs::write(dir.join("certs").join("site.test.pem"), ck.cert.pem()).unwrap();
        std::fs::write(dir.join("certs").join("site.test-key.pem"), ck.key_pair.serialize_pem()).unwrap();
    }
}
