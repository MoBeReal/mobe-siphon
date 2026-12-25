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
| Pull up within each subfolder | Keeps the first level of subfolders and pulls files up into each of those, instead of into the folder you dropped. Dropping `Shows` tidies up `Season 1` and `Season 2` separately. Files directly in `Shows` are left alone, and duplicates are only looked for within one subfolder. |
| Remove empty folders | Subfolders that end up empty are removed. When this is off, they are left in place. |
| Duplicate files | What to do when a file has exactly the same content (compared by BLAKE3 fingerprint, whatever its name; only files of the same size are read, and each file at most once) as a file already in the folder. **Don't check**: the files are moved as usual. **Remove the extra copies**: the copy is removed instead of moved. **Keep all, add _DUPLICATE to their names**: every copy is kept and gets `_DUPLICATE` before its extension, including the one that was already there (`photo.jpg` → `photo_DUPLICATE.jpg`, `photo_DUPLICATE (1).jpg`, …). Identical files that were both already in the folder are marked too. Empty (0-byte) files are never treated as duplicates. (Remove mode never deletes files that were already in the folder.) |
| Delete using the Recycle Bin | When this is off, duplicates and empty folders are deleted for good. |
| Sort files into folders by type | After pulling, files go into Images, Music, Movies, Documents and Archives. The folders and file types can be edited. The next time the same folder is pulled, these folders are left alone. |
| Preview before moving | Shows everything a run would do before anything happens, with a tick box for each item. See below. |
| Enable Undo | Keeps the history of runs. |
| Ask before moving more than N files | Shows a "Move 1,240 files from 85 folders into …?" check before big runs. N is 200 by default; change it in the settings window. Not asked when there is a preview. |
| Check for updates at startup | Once a day, asks GitHub whether a newer release exists and offers to download it. **Update now** downloads the new version, checks it against the SHA-256 that GitHub lists, replaces this .exe and restarts the app. Nothing is installed unless you choose that. You can also check any time with **Help → Check for updates**. |
| Exit when finished | Closes the app after a run. This is handy with the right-click menu. |
| Add to Explorer right-click menu | Right-click a folder, or the empty space inside one, and choose "Pull files up with MoBe". On Windows 11 it's under "Show more options". The menu is registered for the .exe's current location, so if you move the .exe, turn this off and on again. Saved profiles (the first 16) are in a second item, **MoBe Siphon profiles**: picking one uses it for that folder and leaves the options in the window as they are. |

**Options → More settings…**

* **Add before / after the name** works on pulled-up files. `{folder}` becomes
  the folder the file came from and `{n}` becomes 001, 002, … For example,
  `{folder} - ` turns `Vacation\IMG_1.jpg` into `Vacation - IMG_1.jpg`.
* **Sort by type**: the folder names and file types can be edited.
* **Log files**: log moved and removed files, and errors, to
  `%LOCALAPPDATA%\MoBeSiphon\logs\YYYY-MM-DD.log`.

**Filters** (under the toolbar)

Tick **Filters** to pull up only some of the files:

* only some file types, or all except some (**Add…** fills in a whole group,
  such as Images);
* skip files that are too small or too large;
* leave subfolders with certain names alone, such as `Sample`;
* only some file names, or all except some. `*` stands for any text and `?` for
  one character (`IMG_*.jpg`); without them, the text can be anywhere in the name;
* only files changed in the last days, not changed in the last days, or changed
  between two dates.

Files that are left out stay in their folders. Filters are saved in profiles.

**Preview**

With **Preview before moving** on, dropping a folder shows a list of what would
happen: files to move and their new names, duplicates to remove, files to sort
and empty folders to remove. Untick anything you don't want, then choose
**Start**. Unticked files stay where they are, and so do files that turn up
while the preview is open. With `{n}` in the name, or when names clash, the
numbers can shift if you untick files.

**Results**

After a run, a line above the drop area says what happened, with **Undo** and
**Open folder** buttons. Problems are counted there and explained in the log.

**Toolbar**

* **Profile** holds saved sets of options, such as "Photos" with sorting on.
  Choose **Save current options as…** to add one and pick it from the list to
  use it. A profile covers duplicates, empty folders, the Recycle Bin, filters,
  renaming, sorting, the preview and pulling up within each subfolder.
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

If the app crashes or the power goes out in the middle of a run, the run is in
the history the next time the app starts, marked "interrupted", and can be
undone. An undo that was interrupted stays in the history too: undo it again to
put back the rest. (After a power cut, the last moments may be missing.)

Some folders are refused: drive roots, your user folder itself, `Windows`,
`Program Files`, `ProgramData` and `AppData` with everything in them (except
folders in `AppData\Local\Temp`), and any folder that contains one of these.
If a folder looks like a program (an .exe next to .dll files) or a code project
(such as one with `.git` or `node_modules`), the app warns you and asks first,
whatever its size. With a preview, the warning is shown there.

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
   Add a `## 0.7.0` section to `CHANGELOG.md`: it becomes the release notes.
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
`MoBeSiphon-v0.7.0-windows-x64.exe` attached and the notes from
`CHANGELOG.md`. The build stops if the tag doesn't match the version in `Cargo.toml`.
You can edit the release notes on GitHub afterwards; the app shows them in its
"Update available" window.

The update check asks GitHub without signing in, so it only works while the
repository is **public**.

## Code

* `src/suction.rs` has the file logic and its tests (`cargo test`).
* `src/app.rs` has the window, menus, history and settings windows.
* `src/settings.rs` holds the saved options. `src/logfile.rs` writes the log
  files, and `src/history.rs` saves the undo history. `src/journal.rs` keeps the
  undo record of a run while it is still going.
* `src/single_instance.rs` makes sure only one copy of the app runs. The
  copies talk over a named pipe.
* `src/update.rs` checks GitHub for a newer release and installs it.
* `.github/workflows/build.yml` is the automatic Windows build and release.
* `src/tray.rs` is the tray icon and `src/context_menu.rs` is the Explorer
  menu. Both are Windows only.
* `assets/` has the icons. `assets/draw_icon.py` regenerates them
  (`pip install cairocffi`, then `python assets/draw_icon.py assets`).

## License

MIT, see [LICENSE](LICENSE).
