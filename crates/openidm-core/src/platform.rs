//! Platform paths shared by the app and the native-messaging host (Windows and macOS).

use std::io;
use std::path::PathBuf;

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// Where downloads.db and settings.json live. Windows keeps the portable
/// layout (next to the executable); macOS uses Application Support because
/// an .app bundle must not be written into.
pub fn app_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Application Support/OpenIDM")
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// IPC endpoint between the app and the native-messaging host: a named pipe
/// on Windows, a Unix socket inside the app data dir elsewhere.
pub fn ipc_endpoint() -> io::Result<String> {
    #[cfg(windows)]
    {
        crate::winutil::pipe_name()
    }
    #[cfg(not(windows))]
    {
        let dir = app_data_dir();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(dir.join("ipc.sock").to_string_lossy().into_owned())
    }
}

pub fn exe_name(stem: &str) -> String {
    if cfg!(windows) { format!("{stem}.exe") } else { stem.to_string() }
}
