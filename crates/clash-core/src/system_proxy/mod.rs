//! Session-scoped system proxy management with recoverable user-setting snapshots.
mod native;
mod store;
#[cfg(test)]
mod tests;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::Path;
use store::Store;

#[derive(Clone, Copy)]
struct Setting {
    schema: &'static str,
    key: &'static str,
    path: &'static str,
}
macro_rules! setting {
    ($child:literal,$key:literal) => {
        Setting {
            schema: concat!("org.gnome.system.proxy", $child),
            key: $key,
            path: concat!("/system/proxy/", $key),
        }
    };
}
// Explicit paths avoid deriving dconf paths from schema identifiers.
const SETTINGS: &[Setting] = &[
    Setting {
        schema: "org.gnome.system.proxy.http",
        key: "host",
        path: "/system/proxy/http/host",
    },
    Setting {
        schema: "org.gnome.system.proxy.http",
        key: "port",
        path: "/system/proxy/http/port",
    },
    Setting {
        schema: "org.gnome.system.proxy.https",
        key: "host",
        path: "/system/proxy/https/host",
    },
    Setting {
        schema: "org.gnome.system.proxy.https",
        key: "port",
        path: "/system/proxy/https/port",
    },
    Setting {
        schema: "org.gnome.system.proxy.socks",
        key: "host",
        path: "/system/proxy/socks/host",
    },
    Setting {
        schema: "org.gnome.system.proxy.socks",
        key: "port",
        path: "/system/proxy/socks/port",
    },
    Setting {
        schema: "org.gnome.system.proxy.http",
        key: "use-authentication",
        path: "/system/proxy/http/use-authentication",
    },
    Setting {
        schema: "org.gnome.system.proxy.http",
        key: "enabled",
        path: "/system/proxy/http/enabled",
    },
    Setting {
        schema: "org.gnome.system.proxy.ftp",
        key: "host",
        path: "/system/proxy/ftp/host",
    },
    Setting {
        schema: "org.gnome.system.proxy.ftp",
        key: "port",
        path: "/system/proxy/ftp/port",
    },
    setting!("", "use-same-proxy"),
    setting!("", "ignore-hosts"),
    setting!("", "mode"),
];
const MODE: usize = SETTINGS.len() - 1;
trait Backend {
    fn identity(&self) -> Result<String>;
    fn effective(&self, index: usize) -> Result<String>;
    fn user(&self, index: usize) -> Result<Option<String>>;
    fn write(&self, index: usize, value: Option<&str>) -> Result<()>;
}
fn targets(port: u16) -> Vec<String> {
    vec![
        "'127.0.0.1'".into(),
        port.to_string(),
        "'127.0.0.1'".into(),
        port.to_string(),
        "'127.0.0.1'".into(),
        port.to_string(),
        "false".into(),
        "true".into(),
        "''".into(),
        "0".into(),
        "false".into(),
        "['localhost', '127.0.0.1', '::1']".into(),
        "'manual'".into(),
    ]
}
fn values(backend: &impl Backend) -> Result<Vec<Option<String>>> {
    (0..SETTINGS.len()).map(|i| backend.user(i)).collect()
}
fn originals(snapshot: &Value) -> Result<Vec<Option<String>>> {
    Ok(serde_json::from_value(snapshot["original"].clone())?)
}
fn desired(snapshot: &Value) -> Result<Vec<String>> {
    Ok(serde_json::from_value(snapshot["target"].clone())?)
}
fn validate(snapshot: &Value) -> Result<()> {
    if snapshot["version"] != 1
        || !snapshot["owner"].is_string()
        || !snapshot["backend_identity"].is_string()
        || !matches!(
            snapshot["phase"].as_str(),
            Some("applying" | "applied" | "restoring")
        )
        || originals(snapshot)?.len() != SETTINGS.len()
        || desired(snapshot)?.len() != SETTINGS.len()
    {
        bail!("Invalid system-proxy recovery snapshot; preserve it for recovery");
    }
    Ok(())
}
fn conflict(backend: &impl Backend, snapshot: &Value) -> Result<()> {
    let old = originals(snapshot)?;
    let target = desired(snapshot)?;
    let recovery = snapshot["phase"] != "applied";
    for (i, current) in values(backend)?.iter().enumerate() {
        if current.as_deref() != Some(target[i].as_str()) && !(recovery && current == &old[i]) {
            bail!(
                "System proxy was changed outside clash-cli ({}); refusing to overwrite it. Restore this key to the managed value before retrying off",
                SETTINGS[i].path
            );
        }
    }
    Ok(())
}
fn restore(backend: &impl Backend, store: &Store, snapshot: &mut Value) -> Result<()> {
    conflict(backend, snapshot)?;
    snapshot["phase"] = json!("restoring");
    store.save(snapshot)?;
    let old = originals(snapshot)?;
    let target = desired(snapshot)?;
    // Restore the previous (none) mode before changing endpoints.
    for i in std::iter::once(MODE).chain(0..MODE) {
        conflict(backend, snapshot)?;
        let current = backend.user(i)?;
        if current == old[i] {
            continue;
        }
        if current.as_deref() != Some(target[i].as_str()) {
            bail!(
                "System proxy was changed outside clash-cli ({}); refusing to overwrite it. Recovery snapshot retained",
                SETTINGS[i].path
            );
        }
        backend.write(i, old[i].as_deref())?;
        if backend.user(i)? != old[i] {
            bail!(
                "System-proxy restoration could not verify {}",
                SETTINGS[i].path
            );
        }
    }
    store.remove()
}
fn execute(
    backend: &impl Backend,
    store: &Store,
    owner: &Path,
    port: u16,
    action: &str,
) -> Result<Value> {
    if !matches!(action, "on" | "off" | "status") {
        bail!("Unknown system-proxy action");
    }
    let _lock = if action == "status" {
        None
    } else {
        Some(store.lock()?)
    };
    let mut snapshot = store.load()?;
    if let Some(value) = &snapshot {
        validate(value)?;
    }
    if action == "status" {
        let mode = backend.effective(MODE)?;
        let managed = match &snapshot {
            Some(s)
                if s["phase"] == "applied" && s["backend_identity"] == backend.identity()? =>
            {
                values(backend)?
                    .iter()
                    .zip(desired(s)?)
                    .all(|(current, target)| current.as_deref() == Some(target.as_str()))
            }
            _ => false,
        };
        return Ok(
            json!({"backend":"gnome-gsettings","active":mode!="'none'","mode":mode,"managed":managed,"owner":snapshot.as_ref().map(|s|s["owner"].clone()),"phase":snapshot.as_ref().map(|s|s["phase"].clone()),"endpoint":{"http_host":backend.effective(0)?,"http_port":backend.effective(1)?,"https_host":backend.effective(2)?,"https_port":backend.effective(3)?,"socks_host":backend.effective(4)?,"socks_port":backend.effective(5)?}}),
        );
    }
    if let Some(value) = &snapshot
        && value["backend_identity"] != backend.identity()?
    {
        bail!(
            "System-proxy snapshot belongs to another dconf user database; use the original DCONF_PROFILE and XDG_CONFIG_HOME to restore it"
        );
    }
    if let Some(value) = &snapshot
        && value["owner"] != json!(owner)
    {
        bail!(
            "System proxy belongs to another data directory; use --data-dir {} to turn it off",
            value["owner"].as_str().context("Invalid owner")?
        );
    }
    if action == "off" {
        let restored = snapshot.is_some();
        if let Some(mut value) = snapshot {
            restore(backend, store, &mut value)?;
        }
        return Ok(json!({"backend":"gnome-gsettings","restored":restored}));
    }
    if port == 0 {
        bail!("Mixed port must be nonzero");
    }
    if let Some(value) = &snapshot {
        conflict(backend, value)?;
        if value["phase"] != "applied" {
            bail!(
                "An interrupted system-proxy operation needs recovery; run system-proxy off first"
            );
        }
        if desired(value)? != targets(port) {
            bail!("Managed endpoint changed; run system-proxy off before enabling the new port");
        }
        return Ok(json!({"backend":"gnome-gsettings","managed":true,"unchanged":true}));
    }
    if backend.effective(MODE)? != "'none'" {
        bail!(
            "A manual or automatic desktop proxy is already enabled; disable the other proxy client first"
        );
    }
    let initial = json!({"version":1,"owner":owner,"backend_identity":backend.identity()?,"phase":"applying","original":values(backend)?,"target":targets(port)});
    store.save(&initial)?;
    snapshot = Some(initial);
    let value = snapshot.as_mut().context("Missing snapshot")?;
    let apply = (|| -> Result<()> {
        for (i, target) in targets(port).iter().enumerate() {
            conflict(backend, value)?;
            backend.write(i, Some(target))?;
            if backend.user(i)?.as_deref() != Some(target) || backend.effective(i)? != *target {
                bail!("Could not verify system proxy setting {}", SETTINGS[i].path);
            }
        }
        value["phase"] = json!("applied");
        store.save(value)?;
        Ok(())
    })();
    if let Err(error) = apply {
        // If the final snapshot write failed, recovery must accept original keys too.
        value["phase"] = json!("applying");
        if let Err(rollback) = restore(backend, store, value) {
            return Err(error.context(format!("Enabling system proxy failed; rollback also failed: {rollback:#}. Recovery snapshot retained; retry system-proxy off")));
        }
        return Err(error.context("Enabling system proxy failed; previous settings restored"));
    }
    Ok(json!({"backend":"gnome-gsettings","managed":true,"endpoint":format!("127.0.0.1:{port}")}))
}
/// True only when a compatible user desktop/session environment is present.
pub fn available() -> bool {
    native::session_supported() && native::prepare().is_ok()
}
/// Native entry point. No sudo, process-global environment changes or desktop fallback.
pub fn manage(action: &str, data_dir: &Path, port: u16) -> Result<Value> {
    let (backend, store) = native::prepare()?;
    let owner = if action == "status" {
        data_dir.to_path_buf()
    } else {
        std::fs::canonicalize(data_dir)?
    };
    execute(&backend, &store, &owner, port, action)
}
