use super::*;
use std::{cell::RefCell, collections::BTreeMap, fs};
struct Mock {
    identity: String,
    user: RefCell<Vec<Option<String>>>,
    failures: RefCell<BTreeMap<(usize, bool), usize>>,
    writes: RefCell<Vec<usize>>,
    external_after_write: RefCell<Option<(usize, usize, String)>>,
    external_on_read: RefCell<Option<(usize, usize, String)>>,
}
impl Mock {
    fn new() -> Self {
        Self {
            identity: "test-user-db".into(),
            user: RefCell::new(vec![None; SETTINGS.len()]),
            failures: RefCell::new(BTreeMap::new()),
            writes: RefCell::new(vec![]),
            external_after_write: RefCell::new(None),
            external_on_read: RefCell::new(None),
        }
    }
    fn fail(&self, index: usize, setting: bool) {
        self.failures.borrow_mut().insert((index, setting), 1);
    }
}
impl Backend for Mock {
    fn identity(&self) -> Result<String> {
        Ok(self.identity.clone())
    }
    fn effective(&self, index: usize) -> Result<String> {
        Ok(self.user.borrow()[index].clone().unwrap_or_else(|| {
            if index == MODE {
                "'none'".into()
            } else {
                "default".into()
            }
        }))
    }
    fn user(&self, index: usize) -> Result<Option<String>> {
        if let Some((key, remaining, value)) = self.external_on_read.borrow_mut().as_mut()
            && *key == index
        {
            if *remaining == 0 {
                self.user.borrow_mut()[index] = Some(value.clone());
            } else {
                *remaining -= 1;
            }
        }
        Ok(self.user.borrow()[index].clone())
    }
    fn write(&self, index: usize, value: Option<&str>) -> Result<()> {
        if let Some(remaining) = self
            .failures
            .borrow_mut()
            .get_mut(&(index, value.is_some()))
            && *remaining > 0
        {
            *remaining -= 1;
            bail!("mock write failure at key {index}");
        }
        self.writes.borrow_mut().push(index);
        self.user.borrow_mut()[index] = value.map(str::to_owned);
        if self
            .external_after_write
            .borrow()
            .as_ref()
            .is_some_and(|(trigger, _, _)| *trigger == index)
        {
            let (_, changed, external) = self
                .external_after_write
                .borrow_mut()
                .take()
                .context("mock injection")?;
            self.user.borrow_mut()[changed] = Some(external);
        }
        Ok(())
    }
}
fn fixture() -> Result<(tempfile::TempDir, Store, std::path::PathBuf)> {
    let dir = tempfile::tempdir()?;
    #[cfg(unix)]
    let uid = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(dir.path())?.uid()
    };
    let root = fs::canonicalize(dir.path())?;
    let store = Store {
        directory: root.join("shared"),
        #[cfg(unix)]
        uid,
    };
    let owner = root.join("owner");
    fs::create_dir(&owner)?;
    Ok((dir, store, owner))
}
#[test]
fn unset_and_explicit_values_restore_and_mode_is_last() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    mock.user.borrow_mut()[0] = Some("'previous-host'".into());
    mock.user.borrow_mut()[6] = Some("true".into());
    mock.user.borrow_mut()[8] = Some("'old-ftp'".into());
    let before = mock.user.borrow().clone();
    execute(&mock, &store, &owner, 7890, "on")?;
    assert_eq!(mock.writes.borrow().last(), Some(&MODE));
    assert_eq!(mock.effective(6)?, "false");
    assert_eq!(mock.effective(8)?, "''");
    execute(&mock, &store, &owner, 7890, "off")?;
    assert_eq!(*mock.user.borrow(), before);
    assert!(store.load()?.is_none());
    Ok(())
}
#[test]
fn original_snapshot_survives_idempotent_on_and_recovery_retries() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    execute(&mock, &store, &owner, 7890, "on")?;
    let snapshot = fs::read(store.directory.join("snapshot.json"))?;
    execute(&mock, &store, &owner, 7890, "on")?;
    assert_eq!(snapshot, fs::read(store.directory.join("snapshot.json"))?);
    mock.fail(2, false);
    assert!(execute(&mock, &store, &owner, 7890, "off").is_err());
    assert_eq!(
        store.load()?.context("snapshot retained")?["phase"],
        "restoring"
    );
    execute(&mock, &store, &owner, 7890, "off")?;
    assert!(mock.user.borrow().iter().all(Option::is_none));
    Ok(())
}
#[test]
fn failed_on_rolls_back_or_reports_rollback_failure() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    mock.fail(2, true);
    let error = execute(&mock, &store, &owner, 7890, "on").unwrap_err();
    assert!(error.to_string().contains("previous settings restored"));
    assert!(mock.user.borrow().iter().all(Option::is_none));
    assert!(store.load()?.is_none());
    mock.fail(2, true);
    mock.fail(0, false);
    let error = execute(&mock, &store, &owner, 7890, "on").unwrap_err();
    assert!(format!("{error:#}").contains("rollback also failed"));
    assert!(format!("{error:#}").contains("key 0"));
    assert!(format!("{error:#}").contains("key 2"));
    assert!(store.load()?.is_some());
    execute(&mock, &store, &owner, 7890, "off")?;
    Ok(())
}
#[test]
fn ownership_conflicts_external_changes_and_cross_directory_lock() -> Result<()> {
    let (dir, store, owner) = fixture()?;
    let mock = Mock::new();
    execute(&mock, &store, &owner, 7890, "on")?;
    let another = dir.path().join("another");
    fs::create_dir(&another)?;
    assert!(
        execute(&mock, &store, &another, 7890, "off")
            .unwrap_err()
            .to_string()
            .contains("another data directory")
    );
    let lock = store.lock()?;
    assert!(
        execute(&mock, &store, &another, 7890, "on")
            .unwrap_err()
            .to_string()
            .contains("in progress")
    );
    assert!(
        execute(&mock, &store, &owner, 7890, "status")?["managed"]
            .as_bool()
            .unwrap()
    );
    drop(lock);
    mock.user.borrow_mut()[1] = Some("9999".into());
    let before = mock.user.borrow().clone();
    assert!(
        execute(&mock, &store, &owner, 7890, "off")
            .unwrap_err()
            .to_string()
            .contains("outside clash-cli")
    );
    assert_eq!(*mock.user.borrow(), before);
    assert_eq!(
        execute(&mock, &store, &owner, 7890, "status")?["managed"],
        false
    );
    Ok(())
}
#[test]
fn status_does_not_create_state_and_existing_manual_proxy_is_not_replaced() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    execute(&mock, &store, &owner, 7890, "status")?;
    assert!(!store.directory.exists());
    mock.user.borrow_mut()[MODE] = Some("'manual'".into());
    assert!(execute(&mock, &store, &owner, 7890, "on").is_err());
    assert!(mock.writes.borrow().is_empty());
    assert!(store.load()?.is_none());
    Ok(())
}
#[cfg(unix)]
#[test]
fn refuses_snapshot_and_lock_symlinks() -> Result<()> {
    use std::os::unix::fs::symlink;
    let (dir, store, owner) = fixture()?;
    let lock = store.lock()?;
    drop(lock);
    let outside = dir.path().join("outside");
    fs::write(&outside, b"untouched")?;
    symlink(&outside, store.directory.join("snapshot.json"))?;
    assert!(execute(&Mock::new(), &store, &owner, 7890, "status").is_err());
    assert_eq!(fs::read(&outside)?, b"untouched");
    fs::remove_file(store.directory.join("snapshot.json"))?;
    fs::remove_file(store.directory.join("lock"))?;
    symlink(&outside, store.directory.join("lock"))?;
    assert!(store.lock().is_err());
    assert_eq!(fs::read(&outside)?, b"untouched");
    Ok(())
}

#[test]
fn recovery_snapshot_never_applies_to_another_dconf_database() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    execute(&mock, &store, &owner, 7890, "on")?;
    let mut snapshot = store.load()?.context("snapshot")?;
    snapshot["phase"] = json!("applying");
    store.save(&snapshot)?;
    let mut other = Mock::new();
    other.identity = "other-user-db".into();
    assert!(
        execute(&other, &store, &owner, 0, "off")
            .unwrap_err()
            .to_string()
            .contains("another dconf user database")
    );
    assert!(other.writes.borrow().is_empty());
    assert_eq!(store.load()?.context("snapshot")?, snapshot);
    Ok(())
}

#[test]
fn external_change_during_restore_is_not_overwritten() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    execute(&mock, &store, &owner, 7890, "on")?;
    *mock.external_after_write.borrow_mut() = Some((MODE, 1, "9999".into()));
    let error = execute(&mock, &store, &owner, 0, "off").unwrap_err();
    assert!(error.to_string().contains("outside clash-cli"));
    assert_eq!(mock.user(1)?, Some("9999".into()));
    assert_eq!(store.load()?.context("snapshot")?["phase"], "restoring");
    // After the user resolves the conflict, a retry finishes the partial restore.
    mock.user.borrow_mut()[1] = Some("7890".into());
    execute(&mock, &store, &owner, 0, "off")?;
    assert!(mock.user.borrow().iter().all(Option::is_none));
    Ok(())
}

#[test]
fn external_value_observed_after_conflict_scan_is_not_overwritten() -> Result<()> {
    let (_dir, store, owner) = fixture()?;
    let mock = Mock::new();
    execute(&mock, &store, &owner, 7890, "on")?;
    let writes = mock.writes.borrow().len();
    // The first two mode reads belong to the entry and per-step conflict scans.
    // Change it on the fresh per-key read immediately before the first restore.
    *mock.external_on_read.borrow_mut() = Some((MODE, 2, "'auto'".into()));
    let error = execute(&mock, &store, &owner, 0, "off").unwrap_err();
    assert!(error.to_string().contains("outside clash-cli"));
    assert_eq!(mock.user.borrow()[MODE], Some("'auto'".into()));
    assert_eq!(mock.writes.borrow().len(), writes);
    assert_eq!(store.load()?.context("snapshot")?["phase"], "restoring");
    Ok(())
}
