//! Adds "Pull files up with MoBe Siphon" to Explorer's right-click menu for folders.
//! Written under HKEY_CURRENT_USER, so no administrator rights are needed.
//! On Windows 11 it appears under "Show more options".

use std::io;

use crate::{PROFILE_ARG, encode_argument};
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

/// The submenus with the saved profiles: (registry key, folder argument).
const PROFILE_MENUS: [(&str, &str); 2] = [
    (r"Software\Classes\Directory\shell\MoBeSiphonProfiles", "%1"),
    (
        r"Software\Classes\Directory\Background\shell\MoBeSiphonProfiles",
        "%V",
    ),
];

/// Explorer doesn't show more items than this in such a submenu.
pub const MAX_PROFILES: usize = 16;

/// The profiles that are in the menu now.
pub fn profiles() -> Vec<String> {
    let Ok(items) =
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(format!(r"{}\shell", PROFILE_MENUS[0].0))
    else {
        return Vec::new();
    };
    items
        .enum_keys()
        .filter_map(|key| items.open_subkey(key.ok()?).ok()?.get_value("Profile").ok())
        .collect()
}

/// Puts these profiles in the menu, instead of the ones that are there.
pub fn set_profiles(names: &[String]) -> io::Result<()> {
    delete_keys(&PROFILE_MENUS.map(|(path, _)| path))?;
    if names.is_empty() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let exe = exe.display();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (path, arg) in PROFILE_MENUS {
        let (menu, _) = hkcu.create_subkey(path)?;
        menu.set_value("MUIVerb", &"MoBe Siphon profiles")?;
        menu.set_value("Icon", &format!("{exe},0"))?;
        menu.set_value("SubCommands", &"")?; // the items are in "shell" below
        for (i, name) in names.iter().take(MAX_PROFILES).enumerate() {
            let (item, _) = menu.create_subkey(format!(r"shell\{i:03}"))?;
            // A single & would underline the next letter.
            item.set_value("MUIVerb", &name.replace('&', "&&"))?;
            item.set_value("Profile", name)?;
            let (command, _) = item.create_subkey("command")?;
            let profile = format!("{PROFILE_ARG}{}", encode_argument(name));
            command.set_value("", &format!("\"{exe}\" {profile} \"{arg}\""))?;
        }
    }
    Ok(())
}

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
    delete_keys(&ENTRIES.map(|(path, _, _)| path))?;
    set_profiles(&[])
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
    delete_keys(&OLD_KEYS)?;
    register()?;
    Ok(true)
}

fn delete_keys(paths: &[&str]) -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for path in paths {
        match hkcu.delete_subkey_all(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_listed_and_replaced() {
        let before = profiles();
        let names: Vec<String> = ["A & B", "Été", "Photos"].map(String::from).into();
        set_profiles(&names).unwrap();
        assert_eq!(profiles(), names);
        let command: String = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(format!(r"{}\shell\000\command", PROFILE_MENUS[0].0))
            .unwrap()
            .get_value("")
            .unwrap();
        assert!(
            command.ends_with(r#"" --profile=A=20=26=20B "%1""#),
            "{command}"
        );
        set_profiles(&names[2..]).unwrap();
        assert_eq!(profiles(), names[2..]);
        set_profiles(&before).unwrap();
        assert_eq!(profiles(), before);
    }
}
