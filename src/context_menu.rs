//! Adds "Pull files up with MoBe Siphon" to Explorer's right-click menu for folders.
//! Written under HKEY_CURRENT_USER, so no administrator rights are needed.
//! On Windows 11 it appears under "Show more options".

use std::io;

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// (registry key, label, folder argument): right-click on a folder, and
/// right-click on the empty space inside a folder.
const ENTRIES: [(&str, &str, &str); 2] = [
    (
        r"Software\Classes\Directory\shell\MoBeSiphon",
        "Pull files up with MoBe Siphon",
        "%1",
    ),
    (
        r"Software\Classes\Directory\Background\shell\MoBeSiphon",
        "Pull files up into this folder (MoBe Siphon)",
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
    delete_keys(ENTRIES.map(|(path, _, _)| path))
}

/// The entries from before the app was renamed (version 0.5 and earlier).
const OLD_KEYS: [&str; 2] = [
    r"Software\Classes\Directory\shell\MoBeFileManager",
    r"Software\Classes\Directory\Background\shell\MoBeFileManager",
];

/// If the menu was added under the old name, replaces it with the new one,
/// pointing at this .exe. Returns true if it did.
pub fn move_from_old_name() -> io::Result<bool> {
    if RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(OLD_KEYS[0])
        .is_err()
    {
        return Ok(false);
    }
    delete_keys(OLD_KEYS)?;
    register()?;
    Ok(true)
}

fn delete_keys(paths: [&str; 2]) -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for path in paths {
        match hkcu.delete_subkey_all(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}
