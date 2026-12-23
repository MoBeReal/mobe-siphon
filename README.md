# MoBe Siphon

A small Windows app, written in Rust, that tidies up folders. Drop a folder on
the window, or pick one, and every file in its subfolders is moved up into
that folder.
Duplicate names get ` (1)`, ` (2)`, … before the extension, and the emptied
subfolders go to the Recycle Bin.

Up to version 0.5 the app was called **MoBe File Manager**. The first time
MoBe Siphon starts, it carries over the old version's settings, undo history,
logs and Explorer menu entry.

## Build and run (Windows)

```
cargo run --release
```

The program is written to `target\release\mobe_siphon.exe`. Release
builds open no console window. The colorful icon is built into the .exe
(`build.rs`) and is also used for the window and the tray.

* Closing the window hides it in the system tray. To bring it back,
  left-click the tray icon or choose **Launch UI**. The tray menu also has
  **Undo last run**. To quit, choose **Exit** (or **File → Exit**).
* `mobe_siphon.exe --tray` starts hidden in the tray. You could put a
  shortcut with this flag in `shell:startup`.
* `mobe_siphon.exe "C:\Some\Folder"` pulls that folder right away. This
  is what the Explorer right-click menu uses.
* Only one copy of the app runs at a time. If it's already running (even
  hidden in the tray), a new launch passes its folders to the running copy and
  closes. That copy shows its window and does the work. Launching the app
  again just brings the window back.

## Menus

**Options** (ticked boxes are saved between runs)

| Option | What it does |
|---|---|
| Theme | **Light**, **Dark** or **Follow Windows** (the default), which uses the app mode set in Windows. |
| Keep window on top | Keeps the window above other windows. |
| Remove empty folders | Subfolders that end up empty are removed. When this is off, they are left in place. |
| Duplicate files | What to do when a file has exactly the same content (compared by BLAKE3 fingerprint, whatever its name; only files of the same size are read, and each file at most once) as a file already in the folder. **Don't check**: the files are moved as usual. **Remove the extra copies**: the copy is removed instead of moved. **Keep all, add _DUPLICATE to their names**: every copy is kept and gets `_DUPLICATE` before its extension, including the one that was already there (`photo.jpg` → `photo_DUPLICATE.jpg`, `photo_DUPLICATE (1).jpg`, …). Identical files that were both already in the folder are marked too. Empty (0-byte) files are never treated as duplicates. (Remove mode never deletes files that were already in the folder.) |
| Delete using the Recycle Bin | When this is off, duplicates and empty folders are deleted for good. |
| Sort files into folders by type | After pulling, files go into Images, Music, Movies, Documents and Archives. The folders and file types can be edited. The next time the same folder is pulled, these folders are left alone. |
| Enable Undo | Keeps the history of runs. |
| Ask before moving more than N files | Shows a "Move 1,240 files from 85 folders into …?" check before big runs. N is 200 by default; change it in the settings window. |
| Check for updates at startup | Once a day, asks GitHub whether a newer release exists and offers to download it. Nothing is installed automatically. You can also check any time with **Help → Check for updates**. |
| Exit when finished | Closes the app after a run. This is handy with the right-click menu. |
| Add to Explorer right-click menu | Right-click a folder, or the empty space inside one, and choose "Pull files up with MoBe". On Windows 11 it's under "Show more options". The menu is registered for the .exe's current location, so if you move the .exe, turn this off and on again. |

**Options → Rename, sorting and log settings…**

* **Add before / after the name** works on pulled-up files. `{folder}` becomes
  the folder the file came from and `{n}` becomes 001, 002, … For example,
  `{folder} - ` turns `Vacation\IMG_1.jpg` into `Vacation - IMG_1.jpg`.
* **Sort by type**: the folder names and file types can be edited.
* **Log files**: log moved and removed files, and errors, to
  `%LOCALAPPDATA%\MoBeSiphon\logs\YYYY-MM-DD.log`.

**Toolbar**

* **Undo last** undoes the most recent run.
* **History** lists the runs. **Undo selected** undoes any one of them.
  Each run in the list has a ✖ button that removes it from the history, and
  **Clear history…** at the bottom forgets them all. Your files are not
  changed; those runs just can't be undone anymore.
* While the app is working, a progress strip under the toolbar shows the stage
  (counting, checking duplicates, moving, sorting or undoing), the files done
  so far and the current file. Large files being compared get their own bar.
* **Cancel** stops any of these, even in the middle of reading a large file. A
  canceled run can be undone like any other, and a canceled undo can be
  continued from the history.

The last 50 runs are saved in
`%LOCALAPPDATA%\MoBeSiphon\history.json`, so Undo still works after the
app is closed and opened again.

`Thumbs.db`, `desktop.ini` and `.DS_Store` files are not pulled up. A folder
that holds only these files counts as empty and is removed.

Undo puts back:

* moved, renamed and sorted files;
* removed folders;
* duplicates, if they went to the Recycle Bin.

If something can't be put back (for example, another program moved a file
since), the log says which file and why, and that part stays in the history
as "not put back yet". Fix the cause and undo it again, or remove it with ✖.

**Help → About** shows the version and a short how-to. **Help → Project page
on GitHub** opens the repository.

## Publishing a new version

GitHub builds and tests the app on Windows every time you push (see the
**Actions** tab). To publish a release that "Check for updates" will find:

1. Change `version` in `Cargo.toml`, for example to `0.7.0`, and run
   `cargo build` so `Cargo.lock` picks up the new version.
2. Commit and push:
   ```
   git commit -am "Version 0.7.0"
   git push
   ```
3. Tag the version and push the tag:
   ```
   git tag v0.7.0
   git push origin v0.7.0
   ```

GitHub then builds the .exe and publishes a release named after the tag, with
`MoBeSiphon-v0.7.0-windows-x64.exe` attached and notes listing the
changes. The build stops if the tag doesn't match the version in `Cargo.toml`.
You can edit the release notes on GitHub afterwards; the app shows them in its
"Update available" window.

The update check asks GitHub without signing in, so it only works while the
repository is **public**.

## Code

* `src/suction.rs` has the file logic and its tests (`cargo test`).
* `src/app.rs` has the window, menus, history and settings windows.
* `src/settings.rs` holds the saved options. `src/logfile.rs` writes the log
  files, and `src/history.rs` saves the undo history.
* `src/single_instance.rs` makes sure only one copy of the app runs. The
  copies talk over a named pipe.
* `src/update.rs` checks GitHub for a newer release.
* `.github/workflows/build.yml` is the automatic Windows build and release.
* `src/tray.rs` is the tray icon and `src/context_menu.rs` is the Explorer
  menu. Both are Windows only.
* `assets/` has the icons. `assets/draw_icon.py` regenerates them
  (`pip install cairocffi`, then `python assets/draw_icon.py assets`).

## License

MIT, see [LICENSE](LICENSE).
