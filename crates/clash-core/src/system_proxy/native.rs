use super::{Backend, SETTINGS, store::Store};
use anyhow::{Context, Result, bail};
use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub(super) struct Native {
    user_profile: tempfile::NamedTempFile,
    identity: String,
}
fn user_database(profile: &str) -> Result<&str> {
    let first = profile
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .context("Empty dconf profile")?;
    let name = first
        .strip_prefix("user-db:")
        .context("System proxy requires a writable user-db as the first dconf profile database")?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        bail!("Unsupported dconf user database name");
    }
    Ok(name)
}
fn user_read_profile(
    selected: Option<&std::ffi::OsStr>,
    profiles: &Path,
) -> Result<tempfile::NamedTempFile> {
    let selected_path = selected
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("user"));
    let path = if selected_path.is_absolute() {
        selected_path
    } else {
        profiles.join(selected_path)
    };
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if selected.is_none() && error.kind() == std::io::ErrorKind::NotFound => {
            "user-db:user".to_owned()
        }
        Err(error) => return Err(error).context("Cannot read the active dconf profile"),
    };
    let name = user_database(&contents)?;
    let mut file = tempfile::NamedTempFile::new()?;
    writeln!(file, "user-db:{name}")?;
    file.as_file().sync_all()?;
    Ok(file)
}
fn compatible(
    desktop: Option<&str>,
    bus: Option<&str>,
    display: bool,
    sudo: bool,
    root: bool,
) -> bool {
    !sudo
        && !root
        && display
        && bus.is_some_and(|s| !s.is_empty())
        && desktop.is_some_and(|s| {
            s.split(':').any(|part| {
                matches!(
                    part.to_ascii_lowercase().as_str(),
                    "gnome" | "unity" | "budgie"
                )
            })
        })
}
pub(super) fn session_supported() -> bool {
    cfg!(target_os = "linux")
        && compatible(
            env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
            env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
            env::var_os("DISPLAY").is_some() || env::var_os("WAYLAND_DISPLAY").is_some(),
            env::var_os("SUDO_USER").is_some() || env::var_os("SUDO_UID").is_some(),
            env::var("USER").is_ok_and(|s| s == "root"),
        )
}
fn command(program: &str, args: &[&str]) -> Result<String> {
    command_with_profile(program, args, None)
}
fn command_with_profile(program: &str, args: &[&str], profile: Option<&Path>) -> Result<String> {
    let mut process = Command::new(program);
    process.args(args);
    if let Some(profile) = profile {
        process.env("DCONF_PROFILE", profile);
    }
    let mut child = process
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| {
            format!("Cannot execute {program}; GNOME gsettings and dconf are required")
        })?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            bail!("{program} timed out waiting for the desktop settings backend");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!(
            "{program} failed; check the current user's GNOME session, session bus and writable settings"
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
impl Backend for Native {
    fn identity(&self) -> Result<String> {
        Ok(self.identity.clone())
    }
    fn effective(&self, index: usize) -> Result<String> {
        let s = SETTINGS[index];
        command("gsettings", &["get", s.schema, s.key])
    }
    fn user(&self, index: usize) -> Result<Option<String>> {
        let value = command_with_profile(
            "dconf",
            &["read", SETTINGS[index].path],
            Some(self.user_profile.path()),
        )?;
        Ok(if value.is_empty() { None } else { Some(value) })
    }
    fn write(&self, index: usize, value: Option<&str>) -> Result<()> {
        let s = SETTINGS[index];
        if command("gsettings", &["writable", s.schema, s.key])? != "true" {
            bail!("GNOME proxy setting is locked by policy: {}", s.path);
        }
        match value {
            Some(value) => {
                command("gsettings", &["set", s.schema, s.key, value])?;
            }
            None => {
                command("gsettings", &["reset", s.schema, s.key])?;
            }
        }
        Ok(())
    }
}
fn canonical_identity_path(path: &Path) -> Result<PathBuf> {
    if path.try_exists()? {
        return Ok(std::fs::canonicalize(path)?);
    }
    let parent = path.parent().context("Invalid dconf directory")?;
    Ok(canonical_identity_path(parent)?.join(
        path.file_name()
            .context("Invalid dconf directory component")?,
    ))
}
pub(super) fn prepare() -> Result<(Native, Store)> {
    if !session_supported() {
        bail!(
            "System proxy requires a GNOME-compatible Linux desktop session with its session bus; do not use sudo. On headless servers use env, exec or TUN"
        );
    }
    let uid: u32 = command("id", &["-u"])?.parse()?;
    if uid == 0 {
        bail!("System proxy must run as the desktop user, never root or sudo");
    }
    if env::var("GSETTINGS_BACKEND").is_ok_and(|value| value != "dconf") {
        bail!("System proxy requires the dconf GSettings backend");
    }
    if env::var_os("GSETTINGS_SCHEMA_DIR").is_some_and(|v| !v.is_empty()) {
        bail!("Custom GSETTINGS_SCHEMA_DIR is unsupported for system proxy");
    }
    let base = match env::var_os("XDG_STATE_HOME") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(env::var_os("HOME").context("HOME missing")?).join(".local/state"),
    };
    if !base.is_absolute() {
        bail!("System-proxy state directory must be absolute");
    }
    command(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
            "org.freedesktop.DBus.GetId",
        ],
    )
    .context("No usable desktop session bus; use env/exec/TUN on headless hosts")?;
    let user_profile = user_read_profile(
        env::var_os("DCONF_PROFILE").as_deref(),
        Path::new("/etc/dconf/profile"),
    )?;
    let profile_contents = std::fs::read_to_string(user_profile.path())?;
    let database = user_database(&profile_contents)?;
    let config = match env::var_os("XDG_CONFIG_HOME") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env::var_os("HOME").context("HOME missing")?).join(".config"),
    };
    if !config.is_absolute() {
        bail!("XDG_CONFIG_HOME must be absolute for system proxy");
    }
    let directory = canonical_identity_path(&config.join("dconf"))?;
    let backend = Native {
        user_profile,
        identity: serde_json::to_string(
            &serde_json::json!({"directory":directory,"database":database}),
        )?,
    };
    // Reading all schemas detects unavailable backends before creating a snapshot.
    for i in 0..SETTINGS.len() {
        backend.effective(i)?;
        backend.user(i)?;
    }
    Ok((
        backend,
        Store {
            directory: base.join("clash-cli-system-proxy"),
            #[cfg(unix)]
            uid,
        },
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_read_profile_excludes_system_databases_and_preserves_custom_user_database() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("custom"),
            "# header\nuser-db:desktop\nsystem-db:local\n",
        )?;
        let profile = user_read_profile(Some(std::ffi::OsStr::new("custom")), dir.path())?;
        assert_eq!(
            std::fs::read_to_string(profile.path())?,
            "user-db:desktop\n"
        );
        let absolute = dir.path().join("custom");
        assert_eq!(
            std::fs::read_to_string(
                user_read_profile(Some(absolute.as_os_str()), dir.path())?.path()
            )?,
            "user-db:desktop\n"
        );
        assert_eq!(
            std::fs::read_to_string(user_read_profile(None, dir.path())?.path())?,
            "user-db:user\n"
        );
        assert!(user_read_profile(Some(std::ffi::OsStr::new("missing")), dir.path()).is_err());
        assert!(user_database("system-db:local\nuser-db:user").is_err());
        Ok(())
    }
    #[test]
    fn rejects_headless_sudo_and_other_desktops() {
        assert!(compatible(
            Some("ubuntu:GNOME"),
            Some("unix:path=/session"),
            true,
            false,
            false
        ));
        assert!(!compatible(Some("GNOME"), None, true, false, false));
        assert!(!compatible(Some("GNOME"), Some("bus"), false, false, false));
        assert!(!compatible(Some("KDE"), Some("bus"), true, false, false));
        assert!(!compatible(Some("GNOME"), Some("bus"), true, true, false));
        assert!(!compatible(Some("GNOME"), Some("bus"), true, false, true));
    }
}
