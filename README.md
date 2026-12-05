# WebDock Dev

WebDock Dev is a single Rust binary with an embedded web UI (http://localhost:9000) and a Windows tray icon to manage local PHP projects (WordPress/Laravel/Symfony) through Docker: hosts file, SSL certificates, Nginx TLS proxy, Apache, PHP 8.1-8.5, MariaDB and phpMyAdmin.

## For users (Windows)

1. Install [Docker Desktop](https://www.docker.com/products/docker-desktop/) and start it once.
2. Run the versioned `WebDock-Dev-Setup-<version>.exe` and follow the wizard (optional: desktop shortcut, start with Windows, mkcert).
3. Launch **WebDock Dev**. A tray icon appears and the dashboard opens. Click **New project**; the portal starts the proxy, database and the needed PHP version by itself (the first run downloads images and shows live progress).

Every action shows a progress overlay with live output. The dashboard is also a PWA: in Edge/Chrome click **Install app** in the header (or the install icon in the address bar) to get a standalone window and a desktop/Start menu shortcut. The portal itself must still be running (tray icon); the installed app shows a hint if it is not. Tray menu: *Open dashboard*, *Start with Windows*, *Quit*. Starting the app a second time just opens the dashboard.

**Where are my website files?** The installer asks for a website folder (default `Documents\WebDockDev\sites`, stored in `%LOCALAPPDATA%\WebDockDev\sites_dir.txt`; `LDP_SITES_DIR` overrides it). New empty projects and Git clones both use `<folder>\<project-name>`; the wizard displays the effective location. The dashboard shows this path under every project, and **Open folder** opens it in Explorer. A new empty project gets a default `index.html` placeholder page (never overwritten if an index file exists).

Click a project name to open its details. You can change its location to an existing folder there; this changes the reference and container mounts, but does **not** move or copy any files. The existing document root must be present in the new folder. To move a project, first move or copy the files yourself, then select that folder. Database and Git operations use the newly selected folder.

## For developers

```
cargo run                    # debug, console logging
.\build-installer.ps1        # versioned application + installer in dist (needs Inno Setup 6)
cargo test
```

### Layout

```
Cargo.toml, build.rs         # build.rs embeds the Windows icon
src/
  main.rs                    # server thread + tray, `--hosts-helper`, `--background`
  config.rs                  # paths (data in %LOCALAPPDATA%\WebDockDev), container names
  jobs.rs                    # background jobs with live logs (drives the UI overlay)
  docker/                    # bollard: status, start/stop/restart, logs, exec; `docker compose` streaming
  hosts/                     # parser.rs (pure), mod.rs (backup, atomic write, CRUD), privilege.rs (elevation)
  cert/                      # mkcert, fallback rcgen
  projects/                  # projects.json, Apache/Nginx configuration, create/delete workflow with rollback
  api/                       # axum router, handlers, embedded UI, localhost guard
  tray.rs                    # Windows tray icon + autostart (HKCU Run)
web/                         # index.html + app.js (Tailwind via CDN)
docker/                      # docker-compose.yml + PHP Dockerfile (embedded in the binary)
installer/setup.iss          # Inno Setup script
```

Environment variables: `LDP_PORT`, `LDP_DATA_DIR`, `LDP_SITES_DIR`, `LDP_HOSTS_FILE`, `LDP_DB_ROOT_PASSWORD` (compose, default `root`).

For compatibility with installs made under the former name (Local Dev Portal), the `ldp-` container names, the `LDP_` variables, the compose project name and the hosts-file markers keep their original names. The data folder is `%LOCALAPPDATA%\WebDockDev`; if you used an older version, rename `%LOCALAPPDATA%\LocalDevPortal` to `WebDockDev` (with WebDock Dev closed) to keep your projects, certificates and backups.

### Jobs and the progress overlay

All state-changing endpoints return `202 {"job": id}`. The UI polls `GET /api/jobs/:id` (status, log lines, error) and shows them in the overlay. Jobs run one at a time.

## Permissions (hosts file)

The portal runs as a **normal user**. Only writing the hosts file needs elevated rights, through a minimal helper: `webdock-dev --hosts-helper <staged> <target>`.

- The portal first tries to write directly and only elevates on `PermissionDenied`.
- The helper **refuses** any change outside the `# BEGIN/END LOCAL DEV PORTAL` block, validates domains/IPs, writes `hosts.bak` and replaces the file atomically.

| OS | Mechanism | Notes |
|----|-----------|-------|
| Windows | PowerShell `Start-Process -Verb RunAs` | UAC prompt per change. To avoid prompts, grant your user Modify rights on `C:\Windows\System32\drivers\etc\hosts` (`icacls`). |
| Linux | `pkexec`, fallback `sudo -n` | Passwordless: sudoers rule `you ALL=(root) NOPASSWD: /path/to/webdock-dev --hosts-helper *`, or `setfacl -m u:$USER:rw /etc/hosts`. |
| macOS | `osascript ... with administrator privileges` | Native password dialog. |

Never run the portal itself as root/Administrator.

## Security

- Binds to loopback only; the `Host` header must be localhost/127.0.0.1 (DNS rebinding) and `Origin` of non-GET requests must be the portal itself (CSRF).
- Names, domains, database names and docroot are strictly validated (no injection into hosts/Nginx/SQL).
- Only `ldp-*` containers can be managed.
- For browser-trusted certificates install `mkcert` and click "Install mkcert CA"; otherwise self-signed certificates (rcgen) show a browser warning.
- Proxy, MariaDB and phpMyAdmin are published on `127.0.0.1` by default. Optional LAN access affects only the website proxy; the dashboard, database and phpMyAdmin remain local.

## Local network access

On Windows, open **System → Local network access**, enable the option and save. Approve the Windows administrator prompt. WebDock Dev creates a dedicated Windows Firewall rule allowing inbound TCP ports 80 and 443 from `LocalSubnet` on private and domain network profiles and recreates the website proxy with the new binding. Saving the disabled option binds the proxy to localhost again and removes only that dedicated rule. Docker must be running; if a firewall change or proxy update fails, the job reports the error. If removing the rule fails, save the disabled option again to retry.

Configure DNS or hosts entries on the other device so each site domain resolves to this computer's LAN IP. For HTTPS, install the public mkcert root certificate as trusted on the other device; never share its private key. Self-signed certificates require separate trust. Do not configure router port forwarding. LAN access can expose site data and debug information; firewall rules outside WebDock Dev's control may also permit or block traffic.

The legacy `LDP_BIND` environment or `.env` setting remains effective until the network setting is saved. Afterward the saved option takes precedence, so disabling access also overrides a previously configured `LDP_BIND`. Delete `<data>\network.json` to return to the legacy environment-based setting.

### Sharing the root certificate

With LAN access enabled, a running website proxy and an installed mkcert root CA, open **System → Share root certificate**. Confirm this computer's LAN IPv4 address and create a link. Scan the QR code on the other device or open the link there. The page provides the public root certificate and platform-specific installation guidance. Each link expires after one hour, even if WebDock Dev closes; **Revoke link** disables it early. Disabling LAN access also revokes the link.

The page uses HTTP because the other device does not yet trust the CA. A network attacker could replace the download, so **independently compare the downloaded certificate's SHA-256 fingerprint on the device with the fingerprint shown in the WebDock Dev dashboard before installing it**. Never trust a certificate you cannot verify. Trusting a root CA permits that CA to issue certificates for other websites too: only do so on devices that trust the computer running WebDock Dev. The private root key is never shared; the temporary link contains a secret, so share it only with trusted recipients and do not forward it. Delete the installed CA on the device if trust is no longer needed; revoking the download link does not remove previously installed certificates.

Only the mkcert public root certificate is shared. Sites using self-signed fallback certificates will not become trusted until they have been issued new certificates by this mkcert CA. Site domains still need to resolve to the computer's LAN address.
- The database root password defaults to `root` (local only). Set `LDP_DB_ROOT_PASSWORD` before first start to change it (put it in `<data>\.env`, see `.env.example`; on Windows `%LOCALAPPDATA%\WebDockDev\.env`); the dashboard warns while the default is used.

## Configuration backup

The **System** tab can create, download, import and restore configuration backups (`<data>\backups`, newest 10 kept). A backup contains the project list, Apache module settings and certificates; hosts entries and web-server configuration are rebuilt on restore. Site files and databases are not included. Restoring first makes a safety backup of the current state. On opening the dashboard you are asked to create a new backup when the newest one is older than 30 days.

## Project sources: clone, existing folder, database import

**New project** offers three sources:

- **New empty**: a folder under the sites directory with a placeholder page.
- **Clone Git**: needs [Git](https://git-scm.com) on the PATH. Accepts `https://`, `ssh://`, `git@host:path` URLs or `owner/repo` (GitHub). Private repos work when Git can authenticate non-interactively (credential manager or SSH agent). Open the project's Git tab to pull, commit, push or fetch.
- **Existing folder**: any folder on your PC (Browse… on Windows). It is mounted into the containers at `/ext/<name>` through a generated compose override; files are never copied or moved, and deleting the project never deletes the folder. Git branch/remote are detected and shown.

If `public/index.php` exists, the document root is set to `public` automatically. Remote credentials are redacted in the UI.

**Databases:** enter a database name in the wizard (optionally with a `.sql` file to import), or use the database action in the project's details to create a database, link it and import a dump later. SQL files are found in the project folder or can be typed as a path. Only plain `.sql` files are supported (not `.gz`).

## Changing a project's PHP version

Use the PHP dropdown in the project details (or `POST /api/projects/:name/php` with `{"php_version":"8.4"}`). The portal starts that PHP container if needed, rewrites the vhost and reloads the proxy; your files are untouched. PHP versions that no project uses show a "Remove" button in the Software & security table (`POST /api/php/:version/remove`); the container is recreated automatically when needed again.

## Apache and `.htaccess`

Nginx terminates HTTPS and forwards requests to Apache, which reads `.htaccess` files in the document root and its subdirectories. PHP requests use the selected PHP-FPM version. The first **Start services** or project operation after upgrading starts Apache and migrates existing generated proxy routes; project files and databases are not moved. Keep Docker Desktop running during migration.

`mod_rewrite`, `headers`, `expires`, `deflate`, and `include` are enabled by default and can be changed globally under **System → Apache modules**. Turning a module off can break sites whose `.htaccess` files depend on it. Apache configuration is validated before reloading; errors are reported in the progress overlay. Apache modules are distinct from PHP extensions. A rewrite file must enable its own engine:

```apache
RewriteEngine On
RewriteRule ^dj/events/?$ /dj/settings.php?page=events [L,NC,QSA]
```

Sites without their own matching rewrite rules retain an `/index.php` front-controller fallback. Local site files are trusted configuration: `.htaccess` can alter Apache's behavior for that site.

## Docker Hub rate limit

Anonymous Docker Hub pulls are limited (100 per hour per IP). The first install pulls many images, so sign in to Docker Desktop with a free account first (or run `docker login`). If a job fails with "Docker Hub rate limit reached", sign in or wait an hour and retry.

## Software updates

The "Software & security" section lists Nginx, Apache, MariaDB, phpMyAdmin and each PHP version with installed/latest version, support status (from endoflife.date) and whether a newer image exists. It is checked once a day automatically (or via "Check for updates"), and a banner appears when something is end of life or outdated. "Update" pulls images (PHP images are rebuilt), recreates the container and keeps your files and databases.
