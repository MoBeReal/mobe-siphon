//! Adds "Pull files up with MoBe" to Explorer's right-click menu for folders.
//! Written under HKEY_CURRENT_USER, so no administrator rights are needed.
//! On Windows 11 it appears under "Show more options".

use std::io;

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// (registry key, label, folder argument): right-click on a folder, and
/// right-click on the empty space inside a folder.
const ENTRIES: [(&str, &str, &str); 2] = [
    (
        r"Software\Classes\Directory\shell\MoBeFileManager",
        "Pull files up with MoBe",
        "%1",
    ),
    (
        r"Software\Classes\Directory\Background\shell\MoBeFileManager",
        "Pull files up into this folder (MoBe)",
        "%V",
    ),
];

pub fn is_registered() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(ENTRIES[0].0)
        .is_ok()
}

/// Registers the menu for the .exe that is running now. If the .exe is moved,
/// turn the option off and on again.
pub fn register() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe.display();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (path, label, arg) in ENTRIES {
        let (key, _) = hkcu.create_subkey(path)?;
        key.set_value("", &label)?;
        key.set_value("Icon", &format!("{exe},0"))?;
        let (command, _) = key.create_subkey("command")?;
        command.set_value("", &format!("\"{exe}\" \"{arg}\""))?;
    }
    Ok(())
}

pub fn unregister() -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (path, _, _) in ENTRIES {
        match hkcu.delete_subkey_all(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}
