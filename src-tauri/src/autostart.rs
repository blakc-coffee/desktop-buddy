//! Opt-in "Start with Windows" through a shortcut in the user's Startup folder. No service, no
//! admin rights. The shortcut is the source of truth, so the menu check always matches Windows,
//! and it shows (and can be switched off) in Task Manager's Startup tab.
//!
//! Older builds used the HKCU Run key instead. Windows did not always launch that entry at
//! sign-in, so `refresh` moves an old Run value over to the shortcut.
use std::path::{Path, PathBuf};
use windows::{
    core::{w, Interface, HSTRING, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::{
            Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED},
            Registry::{RegDeleteKeyValueW, RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ},
        },
        UI::Shell::{FOLDERID_Startup, IShellLinkW, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT},
    },
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: &str = "DesktopBuddy";

/// The current user's Startup folder (…\Start Menu\Programs\Startup).
fn startup_dir() -> Result<PathBuf, String> {
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None).map_err(|e| e.to_string())?;
        let path = PathBuf::from(raw.to_string().map_err(|e| e.to_string())?);
        CoTaskMemFree(Some(raw.0 as _));
        Ok(path)
    }
}

fn shortcut(dir: &Path) -> PathBuf {
    dir.join("Desktop Buddy.lnk")
}

/// COM may already be initialised on this thread (the pet's UI thread uses OLE); either is fine.
fn com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn write_shortcut(link: &Path, exe: &Path) -> Result<(), String> {
    com();
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        shell.SetPath(&HSTRING::from(exe.as_os_str())).map_err(|e| e.to_string())?;
        if let Some(folder) = exe.parent() {
            shell.SetWorkingDirectory(&HSTRING::from(folder.as_os_str())).map_err(|e| e.to_string())?;
        }
        shell.SetDescription(w!("Desktop Buddy")).map_err(|e| e.to_string())?;
        let file: IPersistFile = shell.cast().map_err(|e| e.to_string())?;
        file.Save(&HSTRING::from(link.as_os_str()), true).map_err(|e| e.to_string())
    }
}

/// The legacy Run value, if an older build left one.
fn read_run() -> Option<String> {
    let name = HSTRING::from(VALUE);
    let mut buffer = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, &name, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes))
    };
    (status == ERROR_SUCCESS).then(|| {
        let chars = (bytes as usize / 2).saturating_sub(1).min(buffer.len());
        String::from_utf16_lossy(&buffer[..chars])
    })
}

fn delete_run() -> Result<(), String> {
    let name = HSTRING::from(VALUE);
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, &name) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("Windows refused to remove the old startup setting ({}).", status.0))
    }
}

pub fn enabled() -> bool {
    startup_dir().is_ok_and(|dir| shortcut(&dir).exists())
}

pub fn set(on: bool) -> Result<(), String> {
    let link = shortcut(&startup_dir()?);
    if on {
        write_shortcut(&link, &std::env::current_exe().map_err(|e| e.to_string())?)?;
    } else if link.exists() {
        std::fs::remove_file(&link).map_err(|e| format!("Windows refused to remove the startup shortcut ({e})."))?;
    }
    delete_run()
}

/// At launch: move an old Run value to the shortcut, and keep the shortcut pointing at this
/// executable if Buddy was moved (it is portable).
pub fn refresh() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Ok(dir) = startup_dir() else { return };
    let link = shortcut(&dir);
    let migrate = read_run().is_some();
    // Rewriting a tiny .lnk at launch is cheaper than reading its target back.
    if (migrate || link.exists()) && write_shortcut(&link, &exe).is_ok() && migrate {
        let _ = delete_run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_shortcut_round_trips_in_a_folder() {
        let dir = std::env::temp_dir().join(format!("buddy-startup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = shortcut(&dir);
        assert!(link.ends_with("Desktop Buddy.lnk"));
        let exe = std::env::current_exe().unwrap();
        write_shortcut(&link, &exe).unwrap();
        assert!(std::fs::metadata(&link).unwrap().len() > 0);
        std::fs::remove_file(&link).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_folder_is_the_users_startup() {
        let dir = startup_dir().unwrap();
        assert!(dir.ends_with(Path::new("Start Menu").join("Programs").join("Startup")));
    }
}
