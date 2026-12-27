//! Registers the Native Messaging host for Chrome and Edge (current user only, no admin rights).
//! Windows: registry keys pointing at a manifest next to the app.
//! macOS: manifest files in each browser's NativeMessagingHosts folder.

use std::path::{Path, PathBuf};

use openidm_core::platform::exe_name;
use openidm_core::protocol::{EXTENSION_ID, HOST_NAME};
use serde::Serialize;
use serde_json::{json, Value};

const MANIFEST_FILE: &str = "openidm-host.json";

#[derive(Serialize, Debug, Default)]
pub struct BrowserStatus {
    pub chrome: bool,
    pub edge: bool,
    /// False when the host binary is missing next to the app.
    pub host_exists: bool,
}

/// The host manifest: only the OpenIDM extension may talk to the host.
pub fn host_manifest(exe_dir: &Path) -> Value {
    json!({
        "name": HOST_NAME,
        "description": "OpenIDM download manager",
        "path": exe_dir.join(exe_name("openidm-host")),
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    })
}

fn host_exists(exe_dir: &Path) -> bool {
    exe_dir.join(exe_name("openidm-host")).is_file()
}

/// Directory holding the running executable (inside OpenIDM.app/Contents/MacOS on macOS).
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    /// Registry locations Chrome and Edge read (under HKEY_CURRENT_USER).
    const BROWSERS: [(&str, &str); 2] = [
        ("chrome", r"Software\Google\Chrome\NativeMessagingHosts\com.openidm.host"),
        ("edge", r"Software\Microsoft\Edge\NativeMessagingHosts\com.openidm.host"),
    ];

    pub fn register_in(exe_dir: &Path, browsers: &[(&str, &str)]) -> Result<(), String> {
        let failed = || "Integrasi browser tidak bisa didaftarkan.".to_string();
        let manifest = exe_dir.join(MANIFEST_FILE);
        let body = serde_json::to_vec_pretty(&host_manifest(exe_dir)).map_err(|_| failed())?;
        std::fs::write(&manifest, body).map_err(|_| failed())?;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for (_, key) in browsers {
            let (key, _) = hkcu.create_subkey(key).map_err(|_| failed())?;
            key.set_value("", &manifest.to_string_lossy().into_owned()).map_err(|_| failed())?;
        }
        Ok(())
    }

    pub fn status_in(exe_dir: &Path, browsers: &[(&str, &str)]) -> BrowserStatus {
        let expected = exe_dir.join(MANIFEST_FILE);
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let registered = |name: &str| {
            browsers.iter().filter(|(browser, _)| *browser == name).any(|(_, key)| {
                hkcu.open_subkey(key)
                    .and_then(|k| k.get_value::<String, _>(""))
                    .map(|value| Path::new(&value) == expected && expected.is_file())
                    .unwrap_or(false)
            })
        };
        BrowserStatus { chrome: registered("chrome"), edge: registered("edge"), host_exists: host_exists(exe_dir) }
    }

    pub fn register(exe_dir: &Path) -> Result<(), String> {
        register_in(exe_dir, &BROWSERS)
    }

    pub fn status(exe_dir: &Path) -> BrowserStatus {
        status_in(exe_dir, &BROWSERS)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    /// (browser, NativeMessagingHosts directory relative to home) per platform.
    fn browser_dirs() -> Vec<(&'static str, PathBuf)> {
        let home = openidm_core::platform::home_dir();
        #[cfg(target_os = "macos")]
        let rels = [
            ("chrome", "Library/Application Support/Google/Chrome/NativeMessagingHosts"),
            ("edge", "Library/Application Support/Microsoft Edge/NativeMessagingHosts"),
        ];
        #[cfg(not(target_os = "macos"))]
        let rels = [
            ("chrome", ".config/google-chrome/NativeMessagingHosts"),
            ("edge", ".config/microsoft-edge/NativeMessagingHosts"),
        ];
        rels.into_iter().map(|(name, rel)| (name, home.join(rel))).collect()
    }

    fn manifest_path(dir: &Path) -> PathBuf {
        dir.join(format!("{HOST_NAME}.json"))
    }

    pub fn register_in(exe_dir: &Path, browsers: &[(&str, PathBuf)]) -> Result<(), String> {
        let failed = || "Integrasi browser tidak bisa didaftarkan.".to_string();
        let body = serde_json::to_vec_pretty(&host_manifest(exe_dir)).map_err(|_| failed())?;
        for (_, dir) in browsers {
            std::fs::create_dir_all(dir).map_err(|_| failed())?;
            std::fs::write(manifest_path(dir), &body).map_err(|_| failed())?;
        }
        Ok(())
    }

    pub fn status_in(exe_dir: &Path, browsers: &[(&str, PathBuf)]) -> BrowserStatus {
        let expected = host_manifest(exe_dir);
        let registered = |name: &str| {
            browsers.iter().filter(|(browser, _)| *browser == name).any(|(_, dir)| {
                std::fs::read(manifest_path(dir))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .map(|value| value == expected)
                    .unwrap_or(false)
            })
        };
        BrowserStatus { chrome: registered("chrome"), edge: registered("edge"), host_exists: host_exists(exe_dir) }
    }

    pub fn register(exe_dir: &Path) -> Result<(), String> {
        register_in(exe_dir, &browser_dirs())
    }

    pub fn status(exe_dir: &Path) -> BrowserStatus {
        status_in(exe_dir, &browser_dirs())
    }
}

pub use imp::{register, status};
#[cfg(any(windows, test))]
pub use imp::{register_in, status_in};

#[cfg(test)]
mod tests {
    use openidm_core::protocol::EXTENSION_ID;
    use serde_json::json;

    use super::*;

    #[test]
    fn manifest_content() {
        let d = tempfile::tempdir().unwrap();
        let v = host_manifest(d.path());
        assert_eq!(v["name"], "com.openidm.host");
        assert_eq!(v["type"], "stdio");
        assert_eq!(v["allowed_origins"], json!([format!("chrome-extension://{EXTENSION_ID}/")]));
        let path = std::path::Path::new(v["path"].as_str().unwrap());
        assert!(path.is_absolute());
        assert_eq!(path, d.path().join(exe_name("openidm-host")));
    }

    #[cfg(windows)]
    #[test]
    fn register_writes_manifest_and_status_reflects_registry() {
        let d = tempfile::tempdir().unwrap();
        let root = format!(r"Software\OpenIDM-Test-{}", std::process::id());
        let browsers = [("chrome", format!(r"{root}\Chrome")), ("edge", format!(r"{root}\Edge"))];
        let keys: Vec<(&str, &str)> = browsers.iter().map(|(n, k)| (*n, k.as_str())).collect();

        let before = status_in(d.path(), &keys);
        assert_eq!((before.chrome, before.edge, before.host_exists), (false, false, false));

        register_in(d.path(), &keys).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(d.path().join("openidm-host.json")).unwrap()).unwrap();
        assert_eq!(manifest, host_manifest(d.path()));

        let after = status_in(d.path(), &keys);
        assert_eq!((after.chrome, after.edge), (true, true));
        assert!(!after.host_exists);
        std::fs::write(d.path().join(exe_name("openidm-host")), b"x").unwrap();
        assert!(status_in(d.path(), &keys).host_exists);

        let moved = tempfile::tempdir().unwrap();
        assert!(!status_in(moved.path(), &keys).chrome);

        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey_all(&root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn register_writes_manifests_and_status_reflects_them() {
        let d = tempfile::tempdir().unwrap();
        let chrome_dir = d.path().join("chrome");
        let edge_dir = d.path().join("edge");
        let browsers = [("chrome", chrome_dir.clone()), ("edge", edge_dir.clone())];

        let before = status_in(d.path(), &browsers);
        assert_eq!((before.chrome, before.edge, before.host_exists), (false, false, false));

        register_in(d.path(), &browsers).unwrap();
        for dir in [&chrome_dir, &edge_dir] {
            let manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.join("com.openidm.host.json")).unwrap()).unwrap();
            assert_eq!(manifest, host_manifest(d.path()));
        }

        let after = status_in(d.path(), &browsers);
        assert_eq!((after.chrome, after.edge), (true, true));
        assert!(!after.host_exists);
        std::fs::write(d.path().join(exe_name("openidm-host")), b"x").unwrap();
        assert!(status_in(d.path(), &browsers).host_exists);

        let moved = tempfile::tempdir().unwrap();
        assert!(!status_in(moved.path(), &browsers).chrome);
    }
}
