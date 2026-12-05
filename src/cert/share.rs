//! Short-lived, capability-protected download of the public mkcert root certificate.

use crate::{config::Config, docker::DockerClient, error::{AppError, AppResult}};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use qrcode::{render::svg, QrCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{net::{Ipv4Addr, SocketAddrV4}, time::{SystemTime, UNIX_EPOCH}};
use x509_parser::prelude::*;

const CONF: &str = "~webdock-ca-share.conf";
const MARKER: &str = "# Temporary WebDock Dev certificate share\n";
const PAGE: &str = "webdock-ca-share.html";
const CERT: &str = "webdock-ca-share.cer";
const STATE: &str = "ca-share.json";
const LIFETIME: u64 = 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Share {
    pub url: String,
    pub expires_at: u64,
    pub fingerprint: String,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn state_path(cfg: &Config) -> std::path::PathBuf {
    cfg.data_dir.join(STATE)
}

pub fn current(cfg: &Config) -> Result<Option<Share>> {
    match std::fs::read_to_string(state_path(cfg)) {
        Ok(text) => {
            let share: Share = serde_json::from_str(&text).context("invalid certificate share state")?;
            Ok((share.expires_at > now()?).then_some(share))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn qr_data_url(url: &str) -> Result<String> {
    let svg = QrCode::new(url.as_bytes())?.render::<svg::Color>().min_dimensions(256, 256).build();
    Ok(format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)))
}

pub fn suggested_ip() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

fn validate_local_ip(ip: Ipv4Addr) -> AppResult<()> {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || ip.is_link_local() {
        return Err(AppError::BadRequest("enter a local network IPv4 address assigned to this computer".into()));
    }
    std::net::TcpListener::bind(SocketAddrV4::new(ip, 0))
        .map_err(|e| AppError::BadRequest(format!("IPv4 address {ip} is not available on this computer: {e}")))?;
    Ok(())
}

fn public_root() -> AppResult<Vec<u8>> {
    let output = crate::proc::quiet(std::process::Command::new("mkcert").arg("-CAROOT"))
        .output().map_err(|e| AppError::BadRequest(format!("mkcert is required: {e}")))?;
    if !output.status.success() {
        return Err(AppError::BadRequest(format!("mkcert -CAROOT failed: {}", String::from_utf8_lossy(&output.stderr).trim())));
    }
    let root = String::from_utf8(output.stdout).map_err(anyhow::Error::from)?;
    let path = std::path::Path::new(root.trim()).join("rootCA.pem");
    let bytes = std::fs::read(&path).map_err(|e| AppError::BadRequest(format!("mkcert root certificate not found at {}: {e}. Install the mkcert CA first.", path.display())))?;
    validate_public_cert(&bytes)
}

fn validate_public_cert(bytes: &[u8]) -> AppResult<Vec<u8>> {
    let blocks = ::pem::parse_many(bytes).map_err(|e| AppError::BadRequest(format!("invalid mkcert root certificate: {e}")))?;
    if blocks.len() != 1 || blocks[0].tag() != "CERTIFICATE" {
        return Err(AppError::BadRequest("mkcert rootCA.pem must contain exactly one public certificate and no private key".into()));
    }
    let der = blocks[0].contents();
    let (remaining, cert) = parse_x509_certificate(der).map_err(|e| AppError::BadRequest(format!("invalid X.509 root certificate: {e}")))?;
    let ca = cert.basic_constraints().map_err(|e| AppError::BadRequest(format!("invalid CA constraints: {e}")))?
        .is_some_and(|c| c.value.ca);
    if !remaining.is_empty() || !ca {
        return Err(AppError::BadRequest("mkcert rootCA.pem is not a CA certificate".into()));
    }
    Ok(der.to_vec())
}

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

fn signature(expires: u64, uri: &str, secret: &str) -> String {
    // Nginx secure_link requires MD5; the random secret is a suffix to prevent length extension.
    URL_SAFE_NO_PAD.encode(md5::compute(format!("{expires}{uri} {secret}")).0)
}

fn signed_path(expires: u64, uri: &str, secret: &str) -> String {
    format!("{uri}?md5={}&expires={expires}", signature(expires, uri, secret))
}

fn render_conf(ip: Ipv4Addr, page_uri: &str, cert_uri: &str, secret: &str) -> String {
    let location = |uri: &str, file: &str, content_type: &str, disposition: &str| format!(r#"
    location = {uri} {{
        access_log off;
        secure_link $arg_md5,$arg_expires;
        secure_link_md5 "$secure_link_expires$uri {secret}";
        if ($secure_link = "") {{ return 403; }}
        if ($secure_link = "0") {{ return 410; }}
        types {{}}
        default_type {content_type};
        add_header Cache-Control "no-store" always;
        add_header Referrer-Policy "no-referrer" always;
        add_header X-Content-Type-Options "nosniff" always;
        add_header Content-Security-Policy "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'" always;
        {disposition}
        alias /etc/nginx/conf.d/{file};
    }}
"#);
    format!(r#"# Temporary WebDock Dev certificate share
server {{
    listen 80;
    server_name {ip};
    access_log off;
    location / {{ return 404; }}
{}{}
}}
"#, location(page_uri, PAGE, "text/html", ""),
        location(cert_uri, CERT, "application/x-x509-ca-cert", r#"add_header Content-Disposition 'attachment; filename="webdock-root-ca.cer"' always;"#))
}

fn render_page(download: &str) -> String {
    format!(r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>WebDock Dev certificate</title>
<style>body{{font:16px system-ui;max-width:48rem;margin:2rem auto;padding:0 1rem;line-height:1.5}}code{{overflow-wrap:anywhere}}a{{display:inline-block;background:#4338ca;color:white;padding:.8rem;border-radius:.5rem}}strong{{color:#991b1b}}</style></head>
<body><h1>Install the WebDock Dev root certificate</h1>
<p><strong>Security:</strong> Only proceed if you initiated this transfer. Before trusting the certificate, independently compare its SHA-256 fingerprint with the fingerprint shown in WebDock Dev on the computer. This page is transmitted over HTTP and can be altered by someone on the network.</p>
<p><a href="{download}">Download public root certificate</a></p>
<p>Verify the downloaded certificate's SHA-256 fingerprint using a trusted certificate viewer on this device. Do not trust it if it differs or if you cannot verify it.</p>
<ul><li><b>Windows:</b> Open the certificate, select Install Certificate, and choose Trusted Root Certification Authorities.</li>
<li><b>macOS:</b> Open it in Keychain Access and explicitly trust it after comparing the fingerprint.</li>
<li><b>iPhone/iPad:</b> Download and install the profile in Settings, then enable full trust in Settings &gt; General &gt; About &gt; Certificate Trust Settings.</li>
<li><b>Android:</b> In Settings, search for Install a certificate or CA certificate. Steps and app trust vary by device.</li></ul>
<p>DNS for your site must point to the computer hosting WebDock Dev. This link expires after one hour.</p></body></html>"#)
}

fn remove_if_exists(path: &std::path::Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub async fn revoke(cfg: &Config, docker: &DockerClient) -> AppResult<()> {
    let dir = cfg.nginx_conf_dir();
    let conf = dir.join(CONF);
    let has_state = match std::fs::read_to_string(state_path(cfg)) {
        Ok(text) => {
            let _: Share = serde_json::from_str(&text).context("invalid certificate share state")?;
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    let old = match std::fs::read(&conf) {
        Ok(old) => Some(old),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if old.is_some() {
        if !old.as_ref().is_some_and(|bytes| bytes.starts_with(MARKER.as_bytes())) {
            return Err(AppError::Conflict("the certificate-share configuration file is not managed by WebDock Dev; it was not changed".into()));
        }
        docker.ensure_available().await?;
        let running = matches!(docker.proxy_network_state(cfg).await?, Some((true, _)));
        remove_if_exists(&conf)?;
        if running {
            if let Err(error) = docker.reload_proxy().await {
                std::fs::write(&conf, old.as_ref().unwrap())?;
                docker.reload_proxy().await.context("certificate-share revocation rollback failed")?;
                return Err(error.into());
            }
        }
    }
    if has_state || old.is_some() {
        remove_if_exists(&dir.join(PAGE))?;
        remove_if_exists(&dir.join(CERT))?;
        remove_if_exists(&dir.join("~webdock-ca-share.conf.tmp"))?;
        remove_if_exists(&state_path(cfg))?;
    }
    Ok(())
}

pub async fn create(cfg: &Config, docker: &DockerClient, ip: Ipv4Addr) -> AppResult<Share> {
    validate_local_ip(ip)?;
    if crate::projects::load(cfg)?.iter().any(|p| p.domain == ip.to_string()) {
        return Err(AppError::Conflict("a project already uses this IP address as its domain; choose another local address".into()));
    }
    if crate::network::bind_address(cfg)? != "0.0.0.0" {
        return Err(AppError::BadRequest("enable local network access in System first".into()));
    }
    docker.ensure_available().await?;
    if !matches!(docker.proxy_network_state(cfg).await?, Some((true, true))) {
        return Err(AppError::BadRequest("the website proxy must be running with LAN access enabled".into()));
    }
    let der = public_root()?;
    let mut random = [0u8; 64];
    getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("could not generate a secure share token: {e}"))?;
    let token = URL_SAFE_NO_PAD.encode(&random[..32]);
    let secret = URL_SAFE_NO_PAD.encode(&random[32..]);
    let expires = now()? + LIFETIME;
    let page_uri = format!("/webdock-ca-{token}");
    let cert_uri = format!("{page_uri}.cer");
    let page_path = signed_path(expires, &page_uri, &secret);
    let download = signed_path(expires, &cert_uri, &secret);
    let share = Share { url: format!("http://{ip}{page_path}"), expires_at: expires, fingerprint: fingerprint(&der) };
    revoke(cfg, docker).await?;
    let dir = cfg.nginx_conf_dir();
    for file in [PAGE, CERT, "~webdock-ca-share.conf.tmp"] {
        if dir.join(file).exists() {
            return Err(AppError::Conflict(format!("certificate-share file {file} already exists and is not managed by WebDock Dev")));
        }
    }
    let setup: AppResult<()> = async {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(state_path(cfg), serde_json::to_string(&share).map_err(anyhow::Error::from)?)?;
        std::fs::write(dir.join(CERT), der)?;
        std::fs::write(dir.join(PAGE), render_page(&download))?;
        let staging = dir.join("~webdock-ca-share.conf.tmp");
        std::fs::write(&staging, render_conf(ip, &page_uri, &cert_uri, &secret))?;
        std::fs::rename(staging, dir.join(CONF))?;
        docker.reload_proxy().await?;
        Ok(())
    }.await;
    if let Err(error) = setup {
        if let Err(cleanup) = revoke(cfg, docker).await {
            return Err(AppError::Internal(anyhow::anyhow!("could not activate certificate share: {error}; cleanup failed: {cleanup}")));
        }
        return Err(error);
    }
    Ok(share)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ca_pem() -> (String, Vec<u8>) {
        let mut params = rcgen::CertificateParams::new(vec!["example.test".into()]).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        (cert.pem(), cert.der().to_vec())
    }

    #[test]
    fn only_a_single_public_ca_is_accepted() {
        let (pem, der) = ca_pem();
        assert_eq!(validate_public_cert(pem.as_bytes()).unwrap(), der);
        assert!(validate_public_cert(format!("{pem}{pem}").as_bytes()).is_err());
        let key = rcgen::KeyPair::generate().unwrap();
        assert!(validate_public_cert(format!("{pem}{}", key.serialize_pem()).as_bytes()).is_err());
        let leaf = rcgen::generate_simple_self_signed(vec!["example.test".into()]).unwrap();
        assert!(validate_public_cert(leaf.cert.pem().as_bytes()).is_err());
        assert_eq!(fingerprint(&der).split(':').count(), 32);
    }

    #[test]
    fn installed_mkcert_root() {
        if std::env::var_os("WEBDOCK_CHECK_MKCERT_ROOT").is_some() {
            assert!(!public_root().unwrap().is_empty());
        }
    }

    #[test]
    fn signatures_are_uri_and_expiry_specific() {
        assert_ne!(signature(100, "/page", "secret"), signature(101, "/page", "secret"));
        assert_ne!(signature(100, "/page", "secret"), signature(100, "/page.cer", "secret"));
        assert!(qr_data_url("http://192.168.1.1/example").unwrap().starts_with("data:image/svg+xml;base64,"));
    }

    #[test]
    fn qr_encodes_the_full_share_url() {
        let url = "http://192.168.1.25/webdock-ca-abcdefghijklmnopqrstuvwxyz0123456789?md5=abcdefghi&expires=1733345678";
        let qr = QrCode::new(url.as_bytes()).unwrap();
        let scale = 8;
        let width = (qr.width() + 8) * scale;
        let mut pixels = vec![255u8; width * width];
        for y in 0..qr.width() {
            for x in 0..qr.width() {
                if qr[(x, y)] == qrcode::Color::Dark {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            pixels[((y + 4) * scale + dy) * width + (x + 4) * scale + dx] = 0;
                        }
                    }
                }
            }
        }
        let mut decoder = quircs::Quirc::default();
        let codes = decoder.identify(width, width, &pixels);
        let decoded = codes.into_iter().next().unwrap().unwrap().decode().unwrap();
        assert_eq!(decoded.payload, url.as_bytes());
    }

    #[test]
    fn nginx_fixture() {
        let Some(dir) = std::env::var_os("WEBDOCK_SHARE_TEST_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (_, der) = ca_pem();
        let secret = "test-secret-only";
        let uri = "/webdock-ca-test";
        let cert_uri = "/webdock-ca-test.cer";
        let expires = now().unwrap() + 3600;
        std::fs::write(dir.join(CONF), render_conf(Ipv4Addr::LOCALHOST, uri, cert_uri, secret)).unwrap();
        std::fs::write(dir.join(PAGE), render_page(&signed_path(expires, cert_uri, secret))).unwrap();
        std::fs::write(dir.join(CERT), &der).unwrap();
        std::fs::write(dir.join("fixture.json"), serde_json::json!({
            "page": signed_path(expires, uri, secret),
            "cert": signed_path(expires, cert_uri, secret),
            "expired": signed_path(now().unwrap() - 5, cert_uri, secret),
            "soon": signed_path(now().unwrap() + 10, cert_uri, secret),
            "expires_at": expires,
            "fingerprint": fingerprint(&der),
        }).to_string()).unwrap();
    }
}
