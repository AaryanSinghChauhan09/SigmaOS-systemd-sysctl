#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-systemd-sysctl: sysctl.conf / sysctl.d management.
//!
//! Parses systemd-sysctl format (`key = value`, `#` comments, blank
//! lines), persists settings in a drop-in file, and applies them with
//! the real `sysctl` binary (`-p` for a file, `--system` for all).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One `key = value` directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysctlEntry {
    pub key: String,
    pub value: String,
}

/// Parse sysctl.conf-format text. Lines may be `key = value`,
/// `key=value`, comments (`#`) and blanks. A line with no `=` and not
/// a comment is an error (real sysctl rejects it too).
pub fn parse_conf(text: &str) -> Result<Vec<SysctlEntry>, String> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("line {}: expected 'key = value', got {line:?}", i + 1))?;
        let key = key.trim().to_string();
        let value = value.trim().to_string();
        if key.is_empty() {
            return Err(format!("line {}: empty key", i + 1));
        }
        if !valid_key(&key) {
            return Err(format!("line {}: invalid key {key:?}", i + 1));
        }
        if value.is_empty() {
            return Err(format!("line {}: empty value for {key}", i + 1));
        }
        out.push(SysctlEntry { key, value });
    }
    Ok(out)
}

/// sysctl keys are dotted paths of [a-zA-Z0-9_] segments.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 255
        && key.split('.').all(|seg| {
            !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Render entries back to conf text.
pub fn render_conf(entries: &[SysctlEntry]) -> String {
    let mut out = String::from("# SigmaOS sysctl drop-in\n# Managed by sigmaos-systemd-sysctl.\n");
    for e in entries {
        out.push_str(&format!("{} = {}\n", e.key, e.value));
    }
    out
}

/// Persistent store for one sysctl conf file.
pub struct SysctlStore {
    path: PathBuf,
}

impl SysctlStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Default managed drop-in (env-overridable).
    pub fn system() -> Self {
        let path = std::env::var("SIGMAOS_SYSCTL_CONF")
            .unwrap_or_else(|_| "/etc/sysctl.d/99-sigmaos.conf".into());
        Self::new(path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> io::Result<String> {
        match fs::read_to_string(&self.path) {
            Ok(s) => Ok(s),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e),
        }
    }

    /// All entries in the file; last occurrence of a key wins for `get`.
    pub fn entries(&self) -> Result<Vec<SysctlEntry>, String> {
        parse_conf(&self.read().map_err(|e| e.to_string())?)
    }

    /// Effective value of a key (last wins, like sysctl).
    pub fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self
            .entries()?
            .into_iter()
            .rev()
            .find(|e| e.key == key)
            .map(|e| e.value))
    }

    /// Set a key, replacing existing lines for it (or appending).
    /// Preserves unrelated entries and writes atomically.
    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        if !valid_key(key) {
            return Err(format!("invalid sysctl key {key:?}"));
        }
        if value.trim().is_empty() {
            return Err("empty value".into());
        }
        let entries = self.entries()?;
        let mut out: Vec<SysctlEntry> = entries.into_iter().filter(|e| e.key != key).collect();
        out.push(SysctlEntry {
            key: key.to_string(),
            value: value.trim().to_string(),
        });
        self.write(&out)
    }

    /// Remove a key's lines. Returns true if anything was removed.
    pub fn unset(&self, key: &str) -> Result<bool, String> {
        let entries = self.entries()?;
        let before = entries.len();
        let kept: Vec<SysctlEntry> = entries.into_iter().filter(|e| e.key != key).collect();
        if kept.len() == before {
            return Ok(false);
        }
        self.write(&kept)?;
        Ok(true)
    }

    fn write(&self, entries: &[SysctlEntry]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("conf.tmp");
        fs::write(&tmp, render_conf(entries)).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Ok(meta) = fs::metadata(&self.path) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }
}

/// sysctl binary path (env-overridable).
pub fn sysctl_bin() -> PathBuf {
    std::env::var("SIGMAOS_SYSCTL")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/usr/sbin/sysctl"))
}

/// Current runtime value of a key via `sysctl -n`.
pub fn runtime_get(key: &str) -> Result<String, String> {
    let out = Command::new(sysctl_bin())
        .args(["-n", key])
        .output()
        .map_err(|e| format!("cannot run sysctl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "sysctl -n {key}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Apply a conf file via `sysctl -p FILE` (real kernel write; needs
/// privilege for most keys).
pub fn apply_file(path: &Path) -> Result<(), String> {
    let out = Command::new(sysctl_bin())
        .arg("-p")
        .arg(path)
        .output()
        .map_err(|e| format!("cannot run sysctl: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.status.success() {
        // sysctl prints "key = value" lines on stdout; surface them.
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !stdout.is_empty() {
            eprint!("{stdout}");
        }
        Ok(())
    } else {
        Err(format!("sysctl -p {}: {}", path.display(), stderr.trim()))
    }
}

/// Apply all drop-ins via `sysctl --system` (systemd-sysctl order).
pub fn apply_system() -> Result<(), String> {
    let out = Command::new(sysctl_bin())
        .arg("--system")
        .output()
        .map_err(|e| format!("cannot run sysctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "sysctl --system: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Flatten entries to key->value (last wins) for diffing.
pub fn effective_map(entries: &[SysctlEntry]) -> BTreeMap<&str, &str> {
    let mut m = BTreeMap::new();
    for e in entries {
        m.insert(e.key.as_str(), e.value.as_str());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic() {
        let text =
            "# comment\nnet.ipv4.ip_forward = 1\nkernel.hostname=sigmaos\n\n; also comment\n";
        let entries = parse_conf(text).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].key, "net.ipv4.ip_forward");
        assert_eq!(entries[0].value, "1");
        assert_eq!(entries[1].value, "sigmaos");
    }

    #[test]
    fn parse_rejects_bad_lines() {
        assert!(parse_conf("no equals here").is_err());
        assert!(parse_conf("= value").is_err());
        assert!(parse_conf("key =").is_err());
        assert!(parse_conf("bad key! = 1").is_err());
        assert!(parse_conf("single.segment_ok = x").is_ok());
    }

    #[test]
    fn store_set_get_unset() {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ssys-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let store = SysctlStore::new(dir.join("99-test.conf"));
        store.set("net.ipv4.ip_forward", "1").unwrap();
        store.set("kernel.printk", "3 4 1 3").unwrap();
        assert_eq!(
            store.get("net.ipv4.ip_forward").unwrap().as_deref(),
            Some("1")
        );
        // Replace, not duplicate.
        store.set("net.ipv4.ip_forward", "0").unwrap();
        let entries = store.entries().unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.key == "net.ipv4.ip_forward")
                .count(),
            1
        );
        assert!(store.unset("kernel.printk").unwrap());
        assert!(!store.unset("kernel.printk").unwrap());
        assert!(store.get("kernel.printk").unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_rejects_bad_key() {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ssys-bad-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let store = SysctlStore::new(dir.join("c.conf"));
        assert!(store.set("bad key!", "1").is_err());
        assert!(store.set("ok.key", "  ").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
