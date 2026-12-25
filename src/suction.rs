//! "Suction": pulls every file out of the subfolders of a folder and puts it
//! directly in that folder. Options:
//!
//! * remove duplicate files (same content as a file already in the folder), or
//!   mark every copy by adding `_DUPLICATE` to its name;
//! * remove empty folders, to the Recycle Bin or permanently;
//! * add text before/after the names of the files that are pulled up;
//! * sort the files into folders by type (Images, Music, Movies, ...);
//! * undo all of the above.
//!
//! Duplicate names get " (1)", " (2)", ... before the *last* dot, files with
//! no extension are handled too, linked folders are not followed, drive roots
//! and system folders are refused, and each run has its own undo record.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::journal::{Journal, Step};

/// What a log line is about, so the log file can keep only some kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    /// A file was moved (pulled up, sorted or put back).
    Moved,
    /// A duplicate file or an empty folder was removed.
    Removed,
    Error,
}

pub type Log<'a> = dyn FnMut(Kind, String) + 'a;

/// A folder that files of some types are sorted into, e.g. Images: jpg, png.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub folder: String,
    /// Extensions separated by commas or spaces, with or without the dot.
    pub extensions: String,
}

impl Category {
    fn new(folder: &str, extensions: &str) -> Self {
        Self {
            folder: folder.into(),
            extensions: extensions.into(),
        }
    }

    fn matches(&self, ext: &str) -> bool {
        extension_in(&self.extensions, ext)
    }
}

/// Is `ext` in a list like "jpg, .png; gif"?
fn extension_in(list: &str, ext: &str) -> bool {
    list.split([',', ' ', ';'])
        .map(|e| e.trim().trim_start_matches('.'))
        .any(|e| !e.is_empty() && e.eq_ignore_ascii_case(ext))
}

/// What the list of file types in [`Filters`] means.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeFilter {
    #[default]
    All,
    /// Only pull up the listed types.
    Only,
    /// Pull up everything except the listed types.
    Skip,
}

/// Which files in the subfolders are pulled up. The others stay where they are.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub types: TypeFilter,
    /// Like [`Category::extensions`]. When empty, all types are pulled up.
    pub extensions: String,
    /// Skip files smaller / larger than this; 0 means no limit.
    pub min_mb: f64,
    pub max_mb: f64,
    /// Names of subfolders to leave alone, separated by commas.
    pub skip_folders: String,
    /// What the list in `names` means.
    pub by_name: TypeFilter,
    /// File names separated by commas; `*` and `?` stand for any text and any
    /// character. A name without them is looked for anywhere in the file name.
    pub names: String,
    pub dates: DateFilter,
    /// For [`DateFilter::Newer`] and [`DateFilter::Older`].
    pub days: u32,
    /// For [`DateFilter::Between`], "YYYY-MM-DD", both included. Either can be empty.
    pub from: String,
    pub to: String,
}

/// Which files to pull up by the day they were last changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateFilter {
    #[default]
    Any,
    /// Changed in the last `days` days.
    Newer,
    /// Not changed in the last `days` days.
    Older,
    Between,
}

/// "2026-12-24", or None for an empty text.
pub fn parse_day(text: &str) -> Result<Option<chrono::NaiveDate>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map(Some)
        .map_err(|_| format!("\"{text}\" is not a date like 2026-12-24"))
}

/// Does the pattern (`*` = any text, `?` = one character) cover the whole name?
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    // Where the last * was, and how much of the name it covers so far.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == '?' || *c == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((at, covered)) = star {
            star = Some((at, covered + 1));
            (p, n) = (at + 1, covered + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

fn name_in(list: &str, path: &Path) -> bool {
    let name: Vec<char> = lower_name(path).chars().collect();
    list.split([',', ';'])
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .any(|p| {
            let p = if p.contains(['*', '?']) {
                p
            } else {
                format!("*{p}*")
            };
            wildcard(&p.chars().collect::<Vec<_>>(), &name)
        })
}

impl Filters {
    /// What is wrong with the filters, if they can't be used as they are.
    pub fn problem(&self) -> Option<String> {
        if self.dates != DateFilter::Between {
            return None;
        }
        match (parse_day(&self.from), parse_day(&self.to)) {
            (Err(e), _) | (_, Err(e)) => Some(e),
            (Ok(Some(from)), Ok(Some(to))) if from > to => {
                Some(format!("{from} is after {to}, so no file can match"))
            }
            _ => None,
        }
    }

    fn wants(&self, path: &Path) -> bool {
        let passes = |mode: TypeFilter, list: &str, listed: &dyn Fn() -> bool| match mode {
            _ if list.trim().is_empty() => true,
            TypeFilter::All => true,
            TypeFilter::Only => listed(),
            TypeFilter::Skip => !listed(),
        };
        if !passes(self.types, &self.extensions, &|| {
            path.extension()
                .is_some_and(|e| extension_in(&self.extensions, &e.to_string_lossy()))
        }) || !passes(self.by_name, &self.names, &|| name_in(&self.names, path))
        {
            return false;
        }
        let any_size = self.min_mb <= 0.0 && self.max_mb <= 0.0;
        if any_size && self.dates == DateFilter::Any {
            return true;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return true; // the problem is reported when the file is pulled up
        };
        let size = meta.len() as f64 / (1024.0 * 1024.0);
        let size_ok = size >= self.min_mb && (self.max_mb <= 0.0 || size <= self.max_mb);
        size_ok && (self.dates == DateFilter::Any || self.wants_date(meta.modified().ok()))
    }

    /// A file without a readable date is left where it is.
    fn wants_date(&self, changed: Option<std::time::SystemTime>) -> bool {
        let Some(changed) = changed else {
            return false;
        };
        let age = std::time::Duration::from_secs(u64::from(self.days) * 24 * 60 * 60);
        // A date in the future counts as new.
        let recent = changed.elapsed().map_or(true, |e| e <= age);
        match self.dates {
            DateFilter::Any => true,
            DateFilter::Newer => recent,
            DateFilter::Older => !recent,
            DateFilter::Between => {
                let day = chrono::DateTime::<chrono::Local>::from(changed).date_naive();
                match (parse_day(&self.from), parse_day(&self.to)) {
                    (Ok(from), Ok(to)) => {
                        from.is_none_or(|d| day >= d) && to.is_none_or(|d| day <= d)
                    }
                    _ => false,
                }
            }
        }
    }

    fn skips_folder(&self, dir: &Path) -> bool {
        let name = lower_name(dir);
        self.skip_folders.split([',', ';']).any(|f| {
            let f = f.trim();
            !f.is_empty() && f.to_lowercase() == name
        })
    }
}

/// What the user left ticked in the preview. Nothing else is touched.
#[derive(Debug, Default, Clone)]
pub struct Approved {
    /// Files to move or rename, and empty folders to remove.
    pub paths: HashSet<PathBuf>,
    /// The ones that were shown as duplicates to remove (also in `paths`).
    pub removals: HashSet<PathBuf>,
}

pub fn default_categories() -> Vec<Category> {
    vec![
        Category::new(
            "Images",
            "jpg, jpeg, png, gif, bmp, tif, tiff, webp, heic, svg, raw, cr2, nef",
        ),
        Category::new("Music", "mp3, wav, flac, aac, ogg, m4a, wma"),
        Category::new(
            "Movies",
            "mp4, mkv, avi, mov, wmv, flv, webm, m4v, mpg, mpeg",
        ),
        Category::new(
            "Documents",
            "pdf, doc, docx, xls, xlsx, ppt, pptx, txt, rtf, odt, csv, md",
        ),
        Category::new("Archives", "zip, rar, 7z, tar, gz, bz2, xz, iso"),
    ]
}

/// What to do with a file whose content is exactly the same as a file
/// already in the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Duplicates {
    /// Don't compare contents; same names just get (1), (2)...
    #[default]
    Keep,
    /// Remove the extra copy (Recycle Bin or for good).
    Remove,
    /// Keep every copy but add `_DUPLICATE` to all their names.
    Mark,
}

/// Added to the names of duplicate files in [`Duplicates::Mark`] mode.
pub const DUPLICATE_TAG: &str = "_DUPLICATE";

/// The choices from the Options window that change what a run does.
#[derive(Debug, Clone)]
pub struct Options {
    pub remove_empty_dirs: bool,
    pub duplicates: Duplicates,
    /// Added before / after the name of every file that is pulled up.
    /// `{folder}` is replaced by the name of the folder the file came from,
    /// `{n}` by a running number (001, 002, ...).
    pub prefix: String,
    pub suffix: String,
    /// Sort the files in the folder into these folders after pulling them up.
    pub sort: Option<Vec<Category>>,
    pub filters: Option<Filters>,
    /// Treat each subfolder of the folder as a folder of its own: files are
    /// pulled up into it, and not further.
    pub each_subfolder: bool,
    /// Set after a preview: only do what was approved there.
    pub approved: Option<Approved>,
}

impl Options {
    fn skips_folder(&self, dir: &Path) -> bool {
        self.filters.as_ref().is_some_and(|f| f.skips_folder(dir))
    }

    /// Do the filters let this file through?
    fn wants(&self, path: &Path) -> bool {
        self.filters.as_ref().is_none_or(|f| f.wants(path))
    }

    fn approves(&self, path: &Path) -> bool {
        self.approved
            .as_ref()
            .is_none_or(|a| a.paths.contains(path))
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            remove_empty_dirs: true,
            duplicates: Duplicates::Keep,
            prefix: String::new(),
            suffix: String::new(),
            sort: None,
            filters: None,
            each_subfolder: false,
            approved: None,
        }
    }
}

/// The folder that files at `path` are pulled up into.
fn home(root: &Path, each_subfolder: bool, path: &Path) -> PathBuf {
    match path.strip_prefix(root).ok().and_then(|p| p.iter().next()) {
        Some(first) if each_subfolder => root.join(first),
        _ => root.to_path_buf(),
    }
}

/// Is this file directly in the folder that files are pulled up into?
pub fn is_home(root: &Path, each_subfolder: bool, file: &Path) -> bool {
    file.parent() == Some(&home(root, each_subfolder, file))
}

/// The folders a run pulls files up into: the folder itself, or each of its
/// subfolders.
fn homes(root: &Path, opts: &Options) -> std::io::Result<Vec<PathBuf>> {
    if !opts.each_subfolder {
        return Ok(vec![root.to_path_buf()]);
    }
    Ok(sorted_entries(root)?
        .into_iter()
        .filter(|e| e.is_dir && !opts.skips_folder(&e.path))
        .map(|e| e.path)
        .collect())
}

/// Files Windows (and macOS) create on their own in folders. They are not
/// pulled up, and a folder holding only these counts as empty.
const JUNK_FILES: [&str; 5] = [
    "thumbs.db",
    "ehthumbs.db",
    "ehthumbs_vista.db",
    "desktop.ini",
    ".ds_store",
];

pub fn is_junk(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| JUNK_FILES.contains(&n.to_string_lossy().to_lowercase().as_str()))
}

/// How duplicate files and empty folders are removed.
pub trait Remover {
    fn remove(&mut self, path: &Path) -> Result<(), String>;
    /// True when removed items can be brought back by Undo.
    fn recoverable(&self) -> bool;
}

/// Sends things to the Recycle Bin (the default).
pub struct RecycleBin;

impl Remover for RecycleBin {
    fn remove(&mut self, path: &Path) -> Result<(), String> {
        trash::delete(path).map_err(|e| e.to_string())
    }
    fn recoverable(&self) -> bool {
        true
    }
}

/// Deletes for good, without the Recycle Bin.
pub struct DeletePermanently;

impl Remover for DeletePermanently {
    fn remove(&mut self, path: &Path) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            // Only junk files can be left inside; remove_dir fails on anything else.
            for item in fs::read_dir(path).map_err(|e| e.to_string())? {
                let item = item.map_err(|e| e.to_string())?;
                if is_junk(&item.path()) && item.file_type().is_ok_and(|t| t.is_file()) {
                    fs::remove_file(item.path()).map_err(|e| e.to_string())?;
                }
            }
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
        .map_err(|e| e.to_string())
    }
    fn recoverable(&self) -> bool {
        false
    }
}

/// One file that was moved: `from` is where it used to be, `to` where it is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// A duplicate file that was removed instead of being moved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Duplicate {
    pub path: PathBuf,
    pub recycled: bool,
    /// The file it was a copy of.
    #[serde(default)]
    pub same_as: PathBuf,
}

/// Everything one run did, so it can be reported, saved and undone.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub root: PathBuf,
    /// See [`Options::each_subfolder`].
    pub each_subfolder: bool,
    /// Pulled-up files first, then sorted files, in the order they happened.
    pub moves: Vec<Move>,
    pub sorted: usize,
    /// Files already in the folder that got `_DUPLICATE` added (also in `moves`).
    pub renamed: usize,
    /// Files that got `_DUPLICATE` added, counting both kinds.
    pub marked: usize,
    pub duplicates: Vec<Duplicate>,
    /// Empty folders that were removed, deepest first.
    pub removed_dirs: Vec<PathBuf>,
    /// Sorting folders (Images, Music, ...) this run created.
    pub created_dirs: Vec<PathBuf>,
    /// Files the filters left where they were.
    pub filtered: usize,
    pub errors: usize,
    /// The run was stopped with Cancel before the end.
    pub canceled: bool,
    /// What was left after an undo that didn't fully work.
    pub partial: bool,
    /// The app or the PC stopped in the middle of the run. The last steps in
    /// this report may not have happened.
    pub interrupted: bool,
    /// An undo of this run was started. When this is found in the saved
    /// history, that undo was cut short, and part of it may be put back already.
    pub undoing: bool,
}

impl Report {
    /// Files pulled up out of subfolders.
    pub fn pulled(&self) -> usize {
        self.moves.len().saturating_sub(self.sorted + self.renamed)
    }

    /// Works out `sorted`, `renamed` and `marked` from the moves.
    pub fn count_moves(&mut self) {
        let tagged = |p: &Path| p.file_name().is_some_and(|n| has_tag(&n.to_string_lossy()));
        (self.sorted, self.renamed, self.marked) = (0, 0, 0);
        for m in &self.moves {
            let is_home = |p: &Path| is_home(&self.root, self.each_subfolder, p);
            let was_here = is_home(&m.from);
            if !is_home(&m.to) {
                self.sorted += 1;
            } else if was_here {
                self.renamed += 1;
            }
            if tagged(&m.to) && !tagged(&m.from) {
                self.marked += 1;
            }
        }
    }

    pub fn changed_anything(&self) -> bool {
        !self.moves.is_empty() || !self.duplicates.is_empty() || !self.removed_dirs.is_empty()
    }
}

impl Report {
    /// "240 files moved, 3 duplicates removed", for the window.
    pub fn outcome(&self) -> String {
        let mut parts = Vec::new();
        for (n, one, many) in [
            (self.pulled(), "file moved", "files moved"),
            (self.sorted, "file sorted", "files sorted"),
            (
                self.marked,
                "file marked as duplicate",
                "files marked as duplicates",
            ),
            (
                self.duplicates.len(),
                "duplicate removed",
                "duplicates removed",
            ),
            (
                self.removed_dirs.len(),
                "empty folder removed",
                "empty folders removed",
            ),
            (
                self.filtered,
                "file left out by the filters",
                "files left out by the filters",
            ),
        ] {
            if n > 0 {
                let what = if n == 1 { one } else { many };
                parts.push(format!("{} {what}", crate::app::group_digits(n)));
            }
        }
        if parts.is_empty() {
            parts.push("nothing to move".into());
        }
        let canceled = if self.canceled { "canceled: " } else { "" };
        format!("{canceled}{}", parts.join(", "))
    }
}

/// Checks the folder before a run. Returns the absolute path to work on.
pub fn validate(folder: &Path) -> Result<PathBuf, String> {
    if folder.as_os_str().is_empty() {
        return Err("Invalid file path.".into());
    }
    let meta =
        fs::metadata(folder).map_err(|_| format!("Folder does not exist: {}", display(folder)))?;
    if !meta.is_dir() {
        return Err(format!("Not a folder: {}", display(folder)));
    }
    let abs =
        simplify(fs::canonicalize(folder).map_err(|e| format!("Path cannot be accessed: {e}"))?);
    if fs::read_dir(&abs).is_err() {
        return Err(format!("Path cannot be accessed: {}", display(&abs)));
    }
    if is_protected(&abs) {
        return Err(format!(
            "Refusing to run on {}: drive roots, your user folder and system folders are protected.",
            display(&abs)
        ));
    }
    Ok(abs)
}

/// Folders where pulling everything up would wreck the system, programs or the
/// user profile.
fn is_protected(abs: &Path) -> bool {
    let folders = |vars: &[&str]| -> Vec<PathBuf> {
        vars.iter()
            .filter_map(std::env::var_os)
            .filter_map(|v| fs::canonicalize(PathBuf::from(v)).ok())
            .collect()
    };
    let homes = folders(&["USERPROFILE", "HOME"]);
    let mut system = folders(&[
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
        "APPDATA",
        "LOCALAPPDATA",
    ]);
    if cfg!(windows) {
        system.extend(homes.iter().map(|h| h.join("AppData")));
    }
    let temp = fs::canonicalize(std::env::temp_dir()).ok();
    protects(abs, &homes, &system, temp.as_deref())
}

/// `homes` are protected themselves (not the folders in them), `system` folders
/// with everything in them, and so is any folder that contains one of these.
/// Folders inside `temp` are fine, although it is in AppData.
fn protects(abs: &Path, homes: &[PathBuf], system: &[PathBuf], temp: Option<&Path>) -> bool {
    // A drive root (C:\) or filesystem root (/) has no parent.
    if abs.parent().is_none() {
        return true;
    }
    let abs = path_key(abs);
    let in_temp = temp.map(path_key).is_some_and(|t| {
        abs != t && abs.starts_with(&t) && system.iter().any(|s| t.starts_with(path_key(s)))
    });
    let contains = |list: &[PathBuf]| list.iter().any(|p| path_key(p).starts_with(&abs));
    contains(homes)
        || contains(system)
        || !in_temp && system.iter().any(|s| abs.starts_with(path_key(s)))
}

/// For comparing paths: Windows treats Photo.jpg and photo.jpg as the same name.
fn path_key(p: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(display(p).to_lowercase())
    } else {
        p.to_path_buf()
    }
}

/// A folder whose files belong where they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Special {
    Program(PathBuf),
    Project(PathBuf),
}

impl Special {
    /// What the folder with these entries looks like, if anything special.
    fn look(dir: &Path, entries: &[Entry]) -> Option<Self> {
        let (mut exe, mut dll) = (false, false);
        for e in entries {
            let name = lower_name(&e.path);
            let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
            if matches!(
                name.as_str(),
                ".git"
                    | ".hg"
                    | ".svn"
                    | "node_modules"
                    | "cargo.toml"
                    | "package.json"
                    | "pyproject.toml"
                    | "go.mod"
                    | "pom.xml"
            ) || (!e.is_dir && matches!(ext, "sln" | "csproj" | "vcxproj"))
            {
                return Some(Self::Project(dir.to_path_buf()));
            }
            exe |= !e.is_dir && ext == "exe";
            dll |= !e.is_dir && ext == "dll";
        }
        (exe && dll).then(|| Self::Program(dir.to_path_buf()))
    }

    pub fn warning(&self) -> String {
        let (what, dir) = match self {
            Self::Program(dir) => ("a program", dir),
            Self::Project(dir) => ("a code project", dir),
        };
        format!(
            "This looks like {what}: {}. Moving its files will probably break it.",
            display(dir)
        )
    }
}

/// What a job is doing right now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Counting the files in the subfolders (the total isn't known yet).
    #[default]
    Counting,
    /// Looking at the files that are already in the folder, for duplicates.
    Checking,
    Moving,
    Sorting,
    /// Undo: moving files back.
    PuttingBack,
    /// Undo: bringing duplicates back from the Recycle Bin.
    Restoring,
}

/// How far along a job is, for the progress bar.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Progress {
    pub stage: Stage,
    /// Files handled so far in this stage.
    pub done: usize,
    /// Files in this stage; 0 while it isn't known.
    pub total: usize,
    /// Name of the file being worked on.
    pub file: String,
    /// Bytes read and size, while a file's content is being read.
    pub read: Option<(u64, u64)>,
}

impl Progress {
    fn new(stage: Stage, total: usize) -> Self {
        Self {
            stage,
            total,
            ..Default::default()
        }
    }

    fn start_file(&mut self, path: &Path) {
        self.file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.read = None;
    }

    fn finish_file(&mut self) {
        self.done += 1;
        self.read = None;
    }
}

/// What a job reports back while it works, and how it is told to stop.
pub struct Hooks<'a> {
    pub log: &'a mut dyn FnMut(Kind, String),
    /// Called often: at every file, and while large files are being read.
    pub progress: &'a mut dyn FnMut(&Progress),
    pub cancel: &'a AtomicBool,
}

/// How much a run will have to do.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Scan {
    /// Files in the subfolders (not counting junk files).
    pub files: usize,
    pub folders: usize,
    /// The first folder found that looks like a program or a code project.
    pub special: Option<Special>,
}

/// Counts the files and subfolders a run would pull from, using the same rules.
/// Stops early when canceled, so check `hooks.cancel` before using the result.
pub fn scan(root: &Path, opts: &Options, hooks: &mut Hooks) -> Scan {
    fn walk(
        dir: &Path,
        opts: &Options,
        scan: &mut Scan,
        progress: &mut Progress,
        hooks: &mut Hooks,
    ) {
        if opts.skips_folder(dir) {
            return;
        }
        scan.folders += 1;
        progress.start_file(dir);
        (hooks.progress)(progress);
        let Ok(entries) = sorted_entries(dir) else {
            return;
        };
        if scan.special.is_none() {
            scan.special = Special::look(dir, &entries);
        }
        for e in entries {
            if hooks.cancel.load(Ordering::Relaxed) {
                return;
            }
            if e.is_dir {
                walk(&e.path, opts, scan, progress, hooks);
            } else if !(e.is_link && fs::metadata(&e.path).is_ok_and(|m| m.is_dir()))
                && !is_junk(&e.path)
                && opts.wants(&e.path)
            {
                scan.files += 1;
                progress.done = scan.files;
            }
        }
        (hooks.progress)(progress);
    }
    let mut scan = Scan::default();
    let mut progress = Progress::new(Stage::Counting, 0);
    (hooks.progress)(&progress);
    let skip = sorting_folder_names(opts);
    if let Ok(entries) = sorted_entries(root) {
        scan.special = Special::look(root, &entries);
    }
    for home in homes(root, opts).unwrap_or_default() {
        let Ok(entries) = sorted_entries(&home) else {
            continue;
        };
        if scan.special.is_none() {
            scan.special = Special::look(&home, &entries);
        }
        for e in entries
            .iter()
            .filter(|e| e.is_dir && !skip.contains(&lower_name(&e.path)))
        {
            walk(&e.path, opts, &mut scan, &mut progress, hooks);
        }
    }
    scan
}

/// Sorting folders made by an earlier run are left alone.
fn sorting_folder_names(opts: &Options) -> HashSet<String> {
    opts.sort
        .iter()
        .flatten()
        .map(|c| clean_name(&c.folder).to_lowercase())
        .filter(|n| !n.is_empty())
        .collect()
}

fn lower_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// [`run_with`] without a preview before it, for the tests.
#[cfg(test)]
pub fn run(
    root: &Path,
    opts: &Options,
    files: usize,
    remover: &mut dyn Remover,
    hooks: &mut Hooks,
) -> Report {
    run_with(
        root,
        opts,
        files,
        Fingerprints::default(),
        None,
        remover,
        hooks,
    )
}

/// Runs suction on `root` (already validated). `files` is the count from
/// [`scan`], for the progress bar; `prints` are the fingerprints a preview
/// already collected. Each step is noted in `journal` before it is done.
pub fn run_with(
    root: &Path,
    opts: &Options,
    files: usize,
    prints: Fingerprints,
    journal: Option<&mut Journal>,
    remover: &mut dyn Remover,
    hooks: &mut Hooks,
) -> Report {
    let mut r = Run::new(root, opts, files, prints, remover, hooks);
    r.journal = journal;
    r.go();
    r.report
}

/// One line of the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub source: PathBuf,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Pull a file up (and perhaps rename or sort it).
    Pull {
        to: PathBuf,
    },
    /// Rename or sort a file that is already in the folder.
    Change {
        to: PathBuf,
    },
    RemoveDuplicate {
        same_as: PathBuf,
    },
    RemoveFolder,
}

/// What a run would do. Made by going through a real run without touching any
/// file, so the two can't disagree.
pub struct Plan {
    pub items: Vec<PlanItem>,
    /// Files the filters leave where they are.
    pub filtered: usize,
    /// Pass these to [`run_with`], so large files aren't read again.
    pub prints: Fingerprints,
}

pub fn plan(root: &Path, opts: &Options, files: usize, hooks: &mut Hooks) -> Plan {
    let log = &mut *hooks.log;
    let mut errors_only = |kind: Kind, line: String| {
        if kind == Kind::Error {
            log(kind, line);
        }
    };
    let mut hooks = Hooks {
        log: &mut errors_only,
        progress: &mut *hooks.progress,
        cancel: hooks.cancel,
    };
    let mut remover = PretendRemover;
    let mut r = Run::new(
        root,
        opts,
        files,
        Fingerprints::default(),
        &mut remover,
        &mut hooks,
    );
    r.pretend = Some(Pretend::default());
    r.go();
    let (report, mut prints) = (r.report, r.prints);
    prints.pretended.clear();

    // A file can move twice (up, then into Images): show only where it ends up.
    let mut items: Vec<PlanItem> = Vec::new();
    let mut at: HashMap<PathBuf, usize> = HashMap::new();
    for m in report.moves {
        let i = at.remove(&m.from).unwrap_or(items.len());
        at.insert(m.to.clone(), i);
        if i == items.len() {
            let action = if is_home(root, opts.each_subfolder, &m.from) {
                Action::Change { to: m.to }
            } else {
                Action::Pull { to: m.to }
            };
            items.push(PlanItem {
                source: m.from,
                action,
            });
        } else if let Action::Pull { to } | Action::Change { to } = &mut items[i].action {
            *to = m.to;
        }
    }
    items.extend(report.duplicates.into_iter().map(|d| PlanItem {
        source: d.path,
        action: Action::RemoveDuplicate { same_as: d.same_as },
    }));
    items.sort_by_cached_key(|i| i.source.to_string_lossy().to_lowercase());
    items.extend(report.removed_dirs.into_iter().map(|source| PlanItem {
        source,
        action: Action::RemoveFolder,
    }));
    Plan {
        items,
        filtered: report.filtered,
        prints,
    }
}

/// For previews: says yes and does nothing.
struct PretendRemover;

impl Remover for PretendRemover {
    fn remove(&mut self, _path: &Path) -> Result<(), String> {
        Ok(())
    }
    fn recoverable(&self) -> bool {
        true
    }
}

/// What a preview has "done" so far, on top of what is really on the disk.
#[derive(Default)]
struct Pretend {
    gone: HashSet<PathBuf>,
    added: HashMap<PathBuf, PathBuf>,
}

impl Pretend {
    fn remove(&mut self, p: &Path) {
        let key = path_key(p);
        self.added.remove(&key);
        self.gone.insert(key);
    }

    fn add(&mut self, p: &Path) {
        let key = path_key(p);
        self.gone.remove(&key);
        self.added.insert(key, p.to_path_buf());
    }
}

impl<'a, 'h> Run<'a, 'h> {
    fn new(
        root: &'a Path,
        opts: &'a Options,
        files: usize,
        mut prints: Fingerprints,
        remover: &'a mut dyn Remover,
        hooks: &'a mut Hooks<'h>,
    ) -> Self {
        prints.forget_changed_files();
        Run {
            root: root.to_path_buf(),
            opts,
            remover,
            hooks,
            files,
            progress: Progress::default(),
            report: Report {
                root: root.to_path_buf(),
                each_subfolder: opts.each_subfolder,
                ..Default::default()
            },
            moved: 0,
            known: HashMap::new(),
            prints,
            counter: 0,
            pretend: None,
            journal: None,
            ours: HashSet::new(),
        }
    }

    /// Is there something at this path (in a preview: would there be)?
    fn exists(&self, path: &Path) -> bool {
        if let Some(p) = &self.pretend {
            let key = path_key(path);
            if p.added.contains_key(&key) {
                return true;
            }
            if p.gone.contains(&key) {
                return false;
            }
        }
        path.symlink_metadata().is_ok()
    }

    /// `dir/name`, or `dir/stem (1).ext`, `dir/stem (2).ext`, ... if taken.
    fn free_target(&self, dir: &Path, name: &str) -> PathBuf {
        let first = dir.join(name);
        if !self.exists(&first) {
            return first;
        }
        let (stem, ext) = split_name(name);
        (1u32..)
            .map(|i| dir.join(format!("{stem} ({i}){ext}")))
            .find(|p| !self.exists(p))
            .expect("a free name exists")
    }

    /// True if the folder is empty or holds only junk files.
    fn only_junk(&self, dir: &Path) -> std::io::Result<bool> {
        for item in fs::read_dir(dir)? {
            let item = item?;
            if self.exists(&item.path()) && (item.file_type()?.is_dir() || !is_junk(&item.path())) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The files now in the folder (in a preview: that would be there).
    fn files_in_root(&self) -> std::io::Result<Vec<PathBuf>> {
        let mut files: Vec<PathBuf> = sorted_entries(&self.root)?
            .into_iter()
            .filter(|e| !e.is_dir && !e.is_link)
            .map(|e| e.path)
            .collect();
        if let Some(p) = &self.pretend {
            files.retain(|f| !p.gone.contains(&path_key(f)));
            files.extend(
                p.added
                    .values()
                    .filter(|f| f.parent() == Some(&self.root))
                    .cloned(),
            );
            files.sort_by_key(|f| lower_name(f));
        }
        Ok(files)
    }

    /// After a preview, a file that was already in the folder may only be renamed
    /// or sorted if it was approved. Files this run pulled up always may.
    fn may_change(&self, path: &Path) -> bool {
        self.opts.approves(path) || self.ours.contains(path)
    }
}

struct Run<'a, 'h> {
    /// The folder files are being pulled up into now.
    root: PathBuf,
    opts: &'a Options,
    remover: &'a mut dyn Remover,
    hooks: &'a mut Hooks<'h>,
    /// Files in the subfolders, from the scan.
    files: usize,
    /// Files handled in the folders that are done (see `homes`).
    moved: usize,
    progress: Progress,
    report: Report,
    /// Files in the folder that new ones are compared with, by size.
    known: HashMap<u64, SameSize>,
    /// Content fingerprints, so each file is read at most once per run.
    prints: Fingerprints,
    counter: u32,
    /// Set for a preview: nothing on the disk is changed.
    pretend: Option<Pretend>,
    /// Where each step is written down before it is done, so that Undo still
    /// works after a crash.
    journal: Option<&'a mut Journal>,
    /// Where the files are that this run moved.
    ours: HashSet<PathBuf>,
}

impl Run<'_, '_> {
    fn info(&mut self, s: String) {
        (self.hooks.log)(Kind::Info, s)
    }
    fn error(&mut self, s: String) {
        self.report.errors += 1;
        (self.hooks.log)(Kind::Error, format!("ERROR: {s}"))
    }

    fn note(&mut self, step: &Step) {
        if let Some(journal) = &mut self.journal
            && let Err(e) = journal.note(step)
        {
            self.journal = None;
            self.error(format!(
                "could not save the undo record during the run: {e}. \
                 Undo will work once the run is finished, but not if it is interrupted."
            ));
        }
    }

    fn start_stage(&mut self, stage: Stage, total: usize) {
        self.progress = Progress::new(stage, total);
        (self.hooks.progress)(&self.progress);
    }

    fn start_file(&mut self, path: &Path) {
        self.progress.start_file(path);
        (self.hooks.progress)(&self.progress);
    }

    fn finish_file(&mut self) {
        self.progress.finish_file();
        (self.hooks.progress)(&self.progress);
    }

    /// True once Cancel was pressed; remembered in the report.
    fn canceled(&mut self) -> bool {
        if !self.report.canceled && self.hooks.cancel.load(Ordering::Relaxed) {
            self.report.canceled = true;
            (self.hooks.log)(
                Kind::Info,
                "Cancel pressed: stopping. Everything done so far can be undone.".into(),
            );
        }
        self.report.canceled
    }

    fn go(&mut self) {
        let root = self.root.clone();
        self.info(format!("Parent Directory: {}", display(&root)));
        match homes(&root, self.opts) {
            Ok(homes) => {
                for home in homes {
                    if self.canceled() {
                        break;
                    }
                    self.root = home;
                    self.known.clear(); // only compared within one folder
                    self.counter = 0;
                    self.pull_up();
                }
            }
            Err(e) => return self.error(format!("cannot read {}: {e}", display(&root))),
        }
        self.summary();
    }

    /// Pulls the files below `self.root` up into it.
    fn pull_up(&mut self) {
        let root = self.root.clone();
        if self.opts.each_subfolder {
            self.info(format!("Pulling up into: {}", display(&root)));
        }
        let entries = match sorted_entries(&root) {
            Ok(e) => e,
            Err(e) => return self.error(format!("cannot read {}: {e}", display(&root))),
        };

        let skip = sorting_folder_names(self.opts);

        if self.opts.duplicates != Duplicates::Keep {
            let here: Vec<&Entry> = entries.iter().filter(|e| !e.is_dir && !e.is_link).collect();
            self.start_stage(Stage::Checking, here.len());
            for e in here {
                if self.canceled() {
                    break;
                }
                self.start_file(&e.path);
                let Ok(m) = fs::metadata(&e.path) else {
                    self.finish_file();
                    continue;
                };
                if m.len() == 0 {
                    self.finish_file(); // empty files are never duplicates
                    continue;
                }
                // Mark mode also tags copies that were both already in the folder.
                // (Remove mode never deletes files that were already there.)
                if self.opts.duplicates == Duplicates::Mark
                    && let Some(original) = self.find_duplicate(&e.path, m.len())
                {
                    self.mark_existing(&original, m.len());
                    self.mark_existing(&e.path, m.len());
                } else {
                    self.remember(e.path.clone(), m.len());
                }
                self.finish_file();
            }
        }

        if !self.canceled() {
            self.start_stage(Stage::Moving, self.files);
            self.progress.done = self.moved;
        }
        for e in &entries {
            if !e.is_dir {
                continue; // files already in the folder stay where they are
            }
            if self.canceled() {
                break;
            }
            if skip.contains(&lower_name(&e.path)) {
                self.info(format!(
                    "Leaving sorting folder alone: {}",
                    display(&e.path)
                ));
            } else {
                self.process_dir(&e.path);
            }
        }

        self.moved = self.progress.done;

        let opts = self.opts;
        if let Some(categories) = &opts.sort
            && !self.canceled()
        {
            self.sort_root(categories);
        }
    }

    fn summary(&mut self) {
        let rep = &self.report;
        let mut parts = vec![format!("{} file(s) moved", rep.pulled())];
        match self.opts.duplicates {
            Duplicates::Keep => {}
            Duplicates::Remove => {
                parts.push(format!("{} duplicate(s) removed", rep.duplicates.len()))
            }
            Duplicates::Mark => {
                parts.push(format!("{} file(s) marked {DUPLICATE_TAG}", rep.marked))
            }
        }
        if self.opts.remove_empty_dirs {
            parts.push(format!(
                "{} empty folder(s) removed",
                rep.removed_dirs.len()
            ));
        }
        if self.opts.sort.is_some() {
            parts.push(format!("{} file(s) sorted", rep.sorted));
        }
        if self.opts.filters.is_some() {
            parts.push(format!("{} file(s) left out by the filters", rep.filtered));
        }
        parts.push(format!("{} error(s)", rep.errors));
        let word = if self.report.canceled {
            "Canceled"
        } else {
            "Done"
        };
        self.info(format!("{word}: {}.", parts.join(", ")));
    }

    fn process_dir(&mut self, dir: &Path) {
        if self.opts.skips_folder(dir) {
            self.info(format!(
                "Folder left alone by the filters: {}",
                display(dir)
            ));
            return;
        }
        self.info(format!("Directory: {}", display(dir)));
        let entries = match sorted_entries(dir) {
            Ok(e) => e,
            Err(e) => return self.error(format!("cannot read {}: {e}", display(dir))),
        };

        for e in entries {
            if self.canceled() {
                return;
            }
            if e.is_dir {
                self.process_dir(&e.path);
            } else if e.is_link && fs::metadata(&e.path).map(|m| m.is_dir()).unwrap_or(false) {
                // A link to a folder elsewhere: leave it alone (its folder stays too).
                self.info(format!("Skipping linked folder: {}", display(&e.path)));
            } else if is_junk(&e.path) {
                // Thumbs.db, desktop.ini...: not worth pulling up.
            } else if !self.opts.wants(&e.path) {
                self.report.filtered += 1;
            } else if !self.opts.approves(&e.path) {
                // Unticked in the preview, or new since then.
            } else {
                self.start_file(&e.path);
                self.pull_file(&e.path);
                if self.canceled() {
                    return;
                }
                self.finish_file();
            }
        }

        if !self.opts.remove_empty_dirs || !self.opts.approves(dir) || self.canceled() {
            return;
        }
        match self.only_junk(dir) {
            Ok(true) => match {
                self.note(&Step::RemoveFolder(dir.to_path_buf()));
                self.remover.remove(dir)
            } {
                Ok(()) => {
                    let how = if self.remover.recoverable() {
                        "sent to the Recycle Bin"
                    } else {
                        "deleted"
                    };
                    (self.hooks.log)(
                        Kind::Removed,
                        format!("Empty folder {how}: {}", display(dir)),
                    );
                    if let Some(p) = &mut self.pretend {
                        p.remove(dir);
                    }
                    self.report.removed_dirs.push(dir.to_path_buf());
                }
                Err(e) => {
                    self.note(&Step::Failed);
                    self.error(format!(
                        "could not remove empty folder {}: {e}",
                        display(dir)
                    ))
                }
            },
            Ok(false) => {}
            Err(e) => self.error(format!("cannot read {}: {e}", display(dir))),
        }
    }

    fn pull_file(&mut self, source: &Path) {
        // Empty files are all "the same", but not copies of each other: they are
        // left out of the duplicate check.
        let size = fs::symlink_metadata(source)
            .map(|m| m.len())
            .ok()
            .filter(|size| *size > 0);
        let mode = self.opts.duplicates;

        let original = match size {
            Some(size) if mode != Duplicates::Keep => self.find_duplicate(source, size),
            _ => None,
        };
        // Canceled while its content was being read: we don't know whether it is
        // a duplicate, so leave the file where it is.
        if mode != Duplicates::Keep && self.canceled() {
            return;
        }

        // After a preview, only remove what was shown there as a duplicate.
        let may_remove = self
            .opts
            .approved
            .as_ref()
            .is_none_or(|a| a.removals.contains(source));
        if let Some(original) = &original
            && mode == Duplicates::Remove
            && may_remove
        {
            let recycled = self.remover.recoverable();
            let duplicate = Duplicate {
                path: source.to_path_buf(),
                recycled,
                same_as: original.clone(),
            };
            self.note(&Step::RemoveDuplicate(duplicate.clone()));
            match self.remover.remove(source) {
                Ok(()) => {
                    let how = if recycled {
                        "sent to the Recycle Bin"
                    } else {
                        "deleted"
                    };
                    (self.hooks.log)(
                        Kind::Removed,
                        format!(
                            "Duplicate {how}: {}  (same as {})",
                            display(source),
                            display(original)
                        ),
                    );
                    if let Some(p) = &mut self.pretend {
                        p.remove(source);
                    }
                    self.report.duplicates.push(duplicate);
                }
                Err(e) => {
                    self.note(&Step::Failed);
                    self.error(format!(
                        "could not remove duplicate {}: {e}",
                        display(source)
                    ))
                }
            }
            return;
        }

        let Some(mut name) = self.new_name(source) else {
            return;
        };
        if let Some(original) = &original
            && mode == Duplicates::Mark
            && let Some(size) = size
        {
            // Mark mode: the copy already in the folder gets the tag too (once).
            self.mark_existing(original, size);
            name = with_tag(&name);
        }
        let target = self.free_target(&self.root, &name);
        if self.move_file(source, &target) {
            if original.is_some() && mode == Duplicates::Mark {
                self.report.marked += 1;
            } else if mode != Duplicates::Keep
                && let Some(size) = size
            {
                self.remember(target, size);
            }
        }
    }

    /// Adds `_DUPLICATE` to a file already in the folder, unless it has it.
    /// Returns where the file is now (None if it couldn't be renamed).
    fn mark_existing(&mut self, path: &Path, size: u64) -> Option<PathBuf> {
        let name = path.file_name()?.to_string_lossy().into_owned();
        if has_tag(&name) || !self.may_change(path) {
            return Some(path.to_path_buf());
        }
        let target = self.free_target(path.parent()?, &with_tag(&name));
        if !self.move_file_as("Marked as duplicate", path, &target) {
            return None;
        }
        self.report.renamed += 1;
        self.report.marked += 1;
        if let Some(quick) = self.prints.quick.get(self.prints.real(&target))
            && let Some(group) = self
                .known
                .get_mut(&size)
                .and_then(|k| k.by_quick.get_mut(quick))
            && let Some(entry) = group.iter_mut().find(|p| p.as_path() == path)
        {
            entry.clone_from(&target);
        }
        Some(target)
    }

    /// A file already in the folder with exactly the same content, if any.
    ///
    /// Only files of the same size are compared, by fingerprint (see
    /// [`Fingerprints`]): a quick one of the start and end of the file first,
    /// and the full one only when the quick ones match.
    fn find_duplicate(&mut self, source: &Path, size: u64) -> Option<PathBuf> {
        self.known.get(&size)?;
        let quick = self.quick_print(source, size)?;

        // Sort the files that were alone with their size until now by fingerprint.
        let unread = std::mem::take(&mut self.known.get_mut(&size)?.unread);
        for path in unread {
            let Some(print) = self.quick_print(&path, size) else {
                if self.canceled() {
                    return None;
                }
                continue; // unreadable (already in the log): nothing to compare with
            };
            self.known
                .get_mut(&size)?
                .by_quick
                .entry(print)
                .or_default()
                .push(path);
        }

        let candidates = self.known.get(&size)?.by_quick.get(&quick)?.clone();
        for candidate in candidates {
            let same = self.with_reader(|prints, on_read| {
                prints.same(source, &candidate, size, quick, on_read)
            });
            match same {
                Ok(true) => return Some(candidate),
                Ok(false) => {}
                Err(_) if self.canceled() => return None,
                Err(e) => self.error(format!(
                    "could not compare {} with {}: {e}",
                    display(source),
                    display(&candidate)
                )),
            }
        }
        None
    }

    /// The file's quick fingerprint, or None if it can't be read (which is
    /// logged) or Cancel was pressed.
    fn quick_print(&mut self, path: &Path, size: u64) -> Option<blake3::Hash> {
        match self.with_reader(|prints, on_read| prints.quick(path, size, on_read)) {
            Ok(print) => Some(print),
            Err(e) => {
                // Canceled reads end with an error too, but that is not worth reporting.
                if !self.canceled() {
                    self.error(format!("could not read {}: {e}", display(path)));
                }
                None
            }
        }
    }

    /// Adds a file to the ones that later files are compared with. Copies of a
    /// remembered file don't need to be added.
    fn remember(&mut self, path: PathBuf, size: u64) {
        self.known.entry(size).or_default().unread.push(path);
    }

    /// Gives the fingerprints a callback that shows how much of a file has been
    /// read, and stops the reading when Cancel is pressed.
    fn with_reader<T>(&mut self, f: impl FnOnce(&mut Fingerprints, &mut OnRead) -> T) -> T {
        let (hooks, progress) = (&mut *self.hooks, &mut self.progress);
        let name = progress.file.clone();
        let result = f(&mut self.prints, &mut |path, read, size| {
            progress.start_file(path);
            progress.read = Some((read, size));
            (hooks.progress)(progress);
            !hooks.cancel.load(Ordering::Relaxed)
        });
        self.progress.file = name;
        self.progress.read = None;
        result
    }

    /// The file's name with the prefix and suffix from the options added.
    fn new_name(&mut self, source: &Path) -> Option<String> {
        let name = source.file_name()?.to_string_lossy().into_owned();
        if self.opts.prefix.is_empty() && self.opts.suffix.is_empty() {
            return Some(name);
        }
        self.counter += 1;
        let folder = source
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fill = |t: &str| {
            clean_chars(
                &t.replace("{folder}", &folder)
                    .replace("{n}", &format!("{:03}", self.counter)),
            )
        };
        let (prefix, suffix) = (fill(&self.opts.prefix), fill(&self.opts.suffix));
        let (stem, ext) = split_name(&name);
        Some(format!("{prefix}{stem}{suffix}{ext}"))
    }

    fn move_file(&mut self, source: &Path, target: &Path) -> bool {
        self.move_file_as("Moved", source, target)
    }

    /// Moves (or renames) a file and records it for undo; `verb` starts the log line.
    fn move_file_as(&mut self, verb: &str, source: &Path, target: &Path) -> bool {
        // fs::rename silently replaces an existing file, so free_target must have
        // found a free name; check again right before moving.
        if self.exists(target) {
            self.error(format!("{} already exists, skipped.", display(target)));
            return false;
        }
        let step = Move {
            from: source.to_path_buf(),
            to: target.to_path_buf(),
        };
        self.note(&Step::Move(step.clone()));
        let result = match &mut self.pretend {
            Some(p) => {
                p.remove(source);
                p.add(target);
                Ok(())
            }
            None => fs::rename(source, target),
        };
        match result {
            Ok(()) => {
                self.prints.moved(source, target, self.pretend.is_some());
                self.ours.remove(source);
                self.ours.insert(target.to_path_buf());
                (self.hooks.log)(
                    Kind::Moved,
                    format!("{verb}: {}  ->  {}", display(source), display(target)),
                );
                self.report.moves.push(step);
                true
            }
            Err(e) => {
                self.note(&Step::Failed);
                self.error(format!("could not move {}: {e}", display(source)));
                false
            }
        }
    }

    /// Moves the files in the folder into Images, Music, ... by extension.
    fn sort_root(&mut self, categories: &[Category]) {
        let root = self.root.clone();
        let mut files = match self.files_in_root() {
            Ok(files) => files,
            Err(e) => return self.error(format!("cannot read {}: {e}", display(&root))),
        };
        files.retain(|f| self.may_change(f));
        self.start_stage(Stage::Sorting, files.len());
        for (i, file) in files.into_iter().enumerate() {
            if self.canceled() {
                return;
            }
            self.progress.done = i;
            self.start_file(&file);
            let ext = file
                .extension()
                .map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_default();
            if ext.is_empty() {
                continue;
            }
            let Some(cat) = categories
                .iter()
                .find(|c| !clean_name(&c.folder).is_empty() && c.matches(&ext))
            else {
                continue;
            };
            let dest = root.join(clean_name(&cat.folder));
            if !dest.is_dir() && !self.report.created_dirs.contains(&dest) {
                if self.exists(&dest) {
                    self.error(format!(
                        "{} exists but is not a folder; not sorting into it.",
                        display(&dest)
                    ));
                    continue;
                }
                self.note(&Step::CreateFolder(dest.clone()));
                if self.pretend.is_none()
                    && let Err(err) = fs::create_dir(&dest)
                {
                    self.note(&Step::Failed);
                    self.error(format!("could not create {}: {err}", display(&dest)));
                    continue;
                }
                self.info(format!("Created sorting folder: {}", display(&dest)));
                self.report.created_dirs.push(dest.clone());
            }
            let Some(name) = file.file_name() else {
                continue;
            };
            let target = self.free_target(&dest, &name.to_string_lossy());
            if self.move_file(&file, &target) {
                self.report.sorted += 1;
            }
        }
    }
}

struct Entry {
    path: PathBuf,
    is_dir: bool,
    is_link: bool,
}

/// Lists a folder sorted by name so runs are predictable (the OS order varies).
fn sorted_entries(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        // file_type() does not follow links; junctions count as links on Windows.
        let ft = item.file_type()?;
        out.push(Entry {
            path: item.path(),
            is_dir: ft.is_dir(),
            is_link: ft.is_symlink(),
        });
    }
    out.sort_by_key(|e| {
        e.path
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
    });
    Ok(out)
}

/// The remembered files of one size. They are only read once a second file of
/// that size turns up, and then found directly by their quick fingerprint.
#[derive(Default)]
struct SameSize {
    unread: Vec<PathBuf>,
    by_quick: HashMap<blake3::Hash, Vec<PathBuf>>,
}

/// BLAKE3 fingerprints of file contents, remembered per path so that each
/// file is read at most once in a run, however often it is compared.
#[derive(Default)]
pub struct Fingerprints {
    /// Start and end of the file (the whole file when it is small).
    quick: HashMap<PathBuf, blake3::Hash>,
    /// The whole file.
    full: HashMap<PathBuf, blake3::Hash>,
    /// Size and date of each file when it was read, to notice later changes.
    read_as: HashMap<PathBuf, (u64, std::time::SystemTime)>,
    /// In a preview: where a file that was only "moved" really is.
    pretended: HashMap<PathBuf, PathBuf>,
}

/// Told before each piece of a file is read: the file, bytes read so far and
/// its size. Returning false stops the reading with an error.
type OnRead<'a> = dyn FnMut(&Path, u64, u64) -> bool + 'a;

/// How much of the start and of the end goes into the quick fingerprint.
const SAMPLE: u64 = 64 * 1024;

impl Fingerprints {
    /// Where the file really is.
    fn real<'p>(&'p self, path: &'p Path) -> &'p Path {
        self.pretended.get(path).map_or(path, PathBuf::as_path)
    }

    /// Notes a file's size and date just before it is read.
    fn note(&mut self, path: &Path) {
        if let Ok(m) = fs::metadata(path)
            && let Ok(date) = m.modified()
        {
            self.read_as
                .entry(path.to_path_buf())
                .or_insert((m.len(), date));
        }
    }

    /// Drops what is known about files that changed since they were read.
    fn forget_changed_files(&mut self) {
        let read_as = &mut self.read_as;
        read_as.retain(|path, seen| {
            fs::metadata(path)
                .is_ok_and(|m| m.modified().is_ok_and(|date| (m.len(), date) == *seen))
        });
        self.quick.retain(|path, _| read_as.contains_key(path));
        self.full.retain(|path, _| read_as.contains_key(path));
    }

    /// Files up to this size are fingerprinted whole straight away.
    fn is_small(size: u64) -> bool {
        size <= 2 * SAMPLE
    }

    fn quick(
        &mut self,
        path: &Path,
        size: u64,
        on_read: &mut OnRead,
    ) -> std::io::Result<blake3::Hash> {
        let path = &self.real(path).to_path_buf();
        if let Some(h) = self.quick.get(path) {
            return Ok(*h);
        }
        self.note(path);
        let hash = if Self::is_small(size) {
            let h = hash_file(path, on_read)?;
            self.full.insert(path.to_path_buf(), h);
            h
        } else {
            let mut file = fs::File::open(path)?;
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0u8; SAMPLE as usize];
            file.read_exact(&mut buf)?;
            hasher.update(&buf);
            file.seek(SeekFrom::End(-(SAMPLE as i64)))?;
            file.read_exact(&mut buf)?;
            hasher.update(&buf);
            hasher.finalize()
        };
        self.quick.insert(path.to_path_buf(), hash);
        Ok(hash)
    }

    fn full(&mut self, path: &Path, on_read: &mut OnRead) -> std::io::Result<blake3::Hash> {
        let path = &self.real(path).to_path_buf();
        if let Some(h) = self.full.get(path) {
            return Ok(*h);
        }
        self.note(path);
        let h = hash_file(path, on_read)?;
        self.full.insert(path.to_path_buf(), h);
        Ok(h)
    }

    /// Same content? `a` and `b` have the same size; `quick_a` is `a`'s quick print.
    fn same(
        &mut self,
        a: &Path,
        b: &Path,
        size: u64,
        quick_a: blake3::Hash,
        on_read: &mut OnRead,
    ) -> std::io::Result<bool> {
        if self.quick(b, size, on_read)? != quick_a {
            return Ok(false);
        }
        if Self::is_small(size) {
            return Ok(true); // the quick print already covered the whole file
        }
        Ok(self.full(a, on_read)? == self.full(b, on_read)?)
    }

    /// Keeps a file's fingerprints when it is moved or renamed.
    fn moved(&mut self, from: &Path, to: &Path, pretend: bool) {
        if pretend {
            let real = self
                .pretended
                .remove(from)
                .unwrap_or_else(|| from.to_path_buf());
            self.pretended.insert(to.to_path_buf(), real);
            return;
        }
        for map in [&mut self.quick, &mut self.full] {
            if let Some(h) = map.remove(from) {
                map.insert(to.to_path_buf(), h);
            }
        }
    }
}

fn hash_file(path: &Path, on_read: &mut OnRead) -> std::io::Result<blake3::Hash> {
    const PIECE: u64 = 1024 * 1024;
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut buf = vec![0u8; size.clamp(4096, PIECE) as usize];
    let mut hasher = blake3::Hasher::new();
    let mut read = 0u64;
    loop {
        if !on_read(path, read, size) {
            return Err(std::io::Error::other("canceled"));
        }
        match file.read(&mut buf) {
            Ok(0) => return Ok(hasher.finalize()),
            Ok(n) => {
                hasher.update(&buf[..n]);
                read += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Compares two files byte for byte (the tests check the fingerprints agree).
#[cfg(test)]
fn files_equal(a: &Path, b: &Path) -> std::io::Result<bool> {
    if fs::metadata(a)?.len() != fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut ra, mut rb) = (
        std::io::BufReader::new(fs::File::open(a)?),
        std::io::BufReader::new(fs::File::open(b)?),
    );
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = read_full(&mut ra, &mut ba)?;
        let m = read_full(&mut rb, &mut bb)?;
        if n != m || ba[..n] != bb[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

#[cfg(test)]
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// True if the name already carries `_DUPLICATE` (also "x_DUPLICATE (2).jpg").
fn has_tag(name: &str) -> bool {
    let (stem, _) = split_name(name);
    let stem = match stem.rfind(" (") {
        Some(i)
            if stem.ends_with(')')
                && stem[i + 2..stem.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_digit()) =>
        {
            &stem[..i]
        }
        _ => stem,
    };
    stem.to_uppercase().ends_with(DUPLICATE_TAG)
}

/// "photo.jpg" -> "photo_DUPLICATE.jpg" (unchanged if it already has the tag).
fn with_tag(name: &str) -> String {
    if has_tag(name) {
        return name.to_string();
    }
    let (stem, ext) = split_name(name);
    format!("{stem}{DUPLICATE_TAG}{ext}")
}

/// "photo.jpg" -> ("photo", ".jpg"); "README" -> ("README", ""); ".env" -> (".env", "").
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

/// Removes characters Windows does not allow in file names.
pub fn clean_name(s: &str) -> String {
    clean_chars(s).trim().to_string()
}

/// Like `clean_name` but keeps spaces at the ends (for prefixes and suffixes).
pub fn clean_chars(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c))
        .collect()
}

/// What an undo achieved.
#[derive(Debug)]
pub struct Undone {
    /// Number of things that went wrong (each is also in the log).
    pub errors: usize,
    /// Moves undone and duplicates brought back.
    pub put_back: usize,
    /// The parts that could not be put back (empty if everything worked), so
    /// they can stay in the history and be tried again later.
    pub left: Report,
}

/// What is still to be undone of a run or an undo that was cut short. It is not
/// known exactly how far that got, so this looks at where the files are now.
fn still_to_undo(report: &Report) -> Report {
    // A file can move more than once (up, then into Images): follow each one.
    let mut files: Vec<Vec<usize>> = Vec::new();
    let mut at: HashMap<&Path, usize> = HashMap::new();
    for (i, m) in report.moves.iter().enumerate() {
        let file = at.remove(m.from.as_path()).unwrap_or(files.len());
        if file == files.len() {
            files.push(Vec::new());
        }
        files[file].push(i);
        at.insert(&m.to, file);
    }

    // Newest first: a later file may have got the name an earlier one had, and
    // must not be mistaken for it.
    let mut taken: HashSet<PathBuf> = HashSet::new();
    let mut undone = vec![false; report.moves.len()];
    for steps in files.iter().rev() {
        let is_at = |p: &Path| !taken.contains(&path_key(p)) && p.symlink_metadata().is_ok();
        let first = &report.moves[steps[0]].from;
        let (place, done) = if is_at(first) {
            (first, 0)
        } else if let Some(n) = steps.iter().rposition(|&i| is_at(&report.moves[i].to)) {
            (&report.moves[steps[n]].to, n + 1)
        } else {
            continue; // it is nowhere to be found; undo will say so
        };
        taken.insert(path_key(place));
        for &i in &steps[done..] {
            undone[i] = true;
        }
    }

    let mut left = report.clone();
    let mut undone = undone.into_iter();
    left.moves.retain(|_| !undone.next().unwrap_or(false));
    left.duplicates
        .retain(|d| d.path.symlink_metadata().is_err());
    left.removed_dirs.retain(|d| !d.is_dir());
    left
}

/// Puts everything back: files moved, sorted or removed as duplicates, and
/// removed folders. When canceled, what wasn't reached yet is in `left`.
pub fn undo(report: &Report, hooks: &mut Hooks) -> Undone {
    let settled;
    let report = if report.interrupted || report.undoing {
        settled = still_to_undo(report);
        &settled
    } else {
        report
    };
    let log: &mut Log = &mut *hooks.log;
    let show = &mut *hooks.progress;
    let canceled = || hooks.cancel.load(Ordering::Relaxed);
    let mut progress = Progress::new(Stage::PuttingBack, report.moves.len());
    show(&progress);
    log(Kind::Info, format!("Undo: {}", display(&report.root)));
    let mut errors = 0;
    let mut fail = |log: &mut Log, s: String| {
        errors += 1;
        log(Kind::Error, format!("ERROR: {s}"));
    };
    let mut left = Report {
        root: report.root.clone(),
        partial: true,
        ..Default::default()
    };

    // Recreate removed folders first (including ones that held no files).
    for dir in report.removed_dirs.iter().rev() {
        if let Err(e) = fs::create_dir_all(dir) {
            fail(
                log,
                format!("could not recreate the folder {}: {e}", display(dir)),
            );
            left.removed_dirs.insert(0, dir.clone());
        }
    }

    let (mut undone, mut restored) = (0, 0);
    // `left.moves` is filled newest first here and turned around afterwards.
    for (i, m) in report.moves.iter().rev().enumerate() {
        if canceled() {
            left.moves.push(m.clone());
            continue;
        }
        progress.done = i;
        progress.start_file(&m.from);
        show(&progress);
        if m.to.symlink_metadata().is_err() {
            fail(
                log,
                format!(
                    "{} is no longer where MoBe Siphon put it (it was moved, renamed or deleted since), \
                     so it can't be put back to {}.",
                    display(&m.to),
                    display(&m.from)
                ),
            );
            left.moves.push(m.clone());
            continue;
        }
        if m.from.symlink_metadata().is_ok() {
            fail(
                log,
                format!(
                    "{} already exists, so {} was left where it is.",
                    display(&m.from),
                    display(&m.to)
                ),
            );
            left.moves.push(m.clone());
            continue;
        }
        if let Some(parent) = m.from.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match fs::rename(&m.to, &m.from) {
            Ok(()) => {
                undone += 1;
                log(
                    Kind::Moved,
                    format!("Restored: {}  ->  {}", display(&m.to), display(&m.from)),
                );
            }
            Err(e) => {
                fail(log, format!("could not put {} back: {e}", display(&m.to)));
                left.moves.push(m.clone());
            }
        }
    }

    left.moves.reverse();

    let mut to_restore = Vec::new();
    for d in &report.duplicates {
        if canceled() {
            if d.recycled {
                left.duplicates.push(d.clone());
            }
        } else if !d.recycled {
            // Nothing can ever bring it back, so it is not kept for later.
            fail(
                log,
                format!(
                    "{} was deleted permanently and cannot be restored.",
                    display(&d.path)
                ),
            );
        } else if d.path.symlink_metadata().is_ok() {
            fail(
                log,
                format!(
                    "{} already exists, so its duplicate stays in the Recycle Bin.",
                    display(&d.path)
                ),
            );
            left.duplicates.push(d.clone());
        } else {
            to_restore.push(d.path.clone());
        }
    }
    if !to_restore.is_empty() {
        progress = Progress::new(Stage::Restoring, to_restore.len());
        show(&progress);
        let results = restore_from_recycle_bin(&to_restore, &mut |done| {
            progress.done = done;
            show(&progress);
            !canceled()
        });
        // Not reached before Cancel: still in the Recycle Bin.
        let reached: HashSet<&PathBuf> = results.iter().map(|(p, _)| p).collect();
        for path in to_restore.iter().filter(|p| !reached.contains(p)) {
            left.duplicates.push(Duplicate {
                path: path.clone(),
                recycled: true,
                same_as: PathBuf::new(),
            });
        }
        for (path, result) in results {
            match result {
                Ok(()) => {
                    restored += 1;
                    log(
                        Kind::Moved,
                        format!("Restored from the Recycle Bin: {}", display(&path)),
                    );
                }
                Err(e) => {
                    fail(
                        log,
                        format!(
                            "could not restore {} from the Recycle Bin: {e}",
                            display(&path)
                        ),
                    );
                    left.duplicates.push(Duplicate {
                        path,
                        recycled: true,
                        same_as: PathBuf::new(),
                    });
                }
            }
        }
    }

    // Sorting folders this run created go away again if they are empty.
    for dir in report.created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
    if !left.moves.is_empty() {
        left.created_dirs = report.created_dirs.clone();
    }

    let word = if canceled() { "canceled" } else { "done" };
    let mut summary = format!("Undo {word}: {undone} move(s) undone");
    if !report.duplicates.is_empty() {
        summary += &format!(", {restored} duplicate(s) restored");
    }
    log(Kind::Info, format!("{summary}, {errors} error(s)."));
    if left.changed_anything() && canceled() {
        log(
            Kind::Info,
            "The rest stays in the history: undo it again to continue.".into(),
        );
    } else if left.changed_anything() {
        log(
            Kind::Info,
            "What couldn't be put back stays in the history: fix the cause (for example, \
             move the file back) and undo it again, or remove it from the history with ✖."
                .into(),
        );
    }
    Undone {
        errors,
        put_back: undone + restored,
        left,
    }
}

/// Restores files from the Recycle Bin. The bin is read only once, however
/// many files there are (reading it is the slow part).
///
/// `on_step` gets the number of files handled so far; when it returns false the
/// rest is skipped and left out of the results.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn restore_from_recycle_bin(
    paths: &[PathBuf],
    on_step: &mut dyn FnMut(usize) -> bool,
) -> Vec<(PathBuf, Result<(), String>)> {
    let mut items = match trash::os_limited::list() {
        Ok(items) => items,
        Err(e) => {
            return paths
                .iter()
                .map(|p| (p.clone(), Err(e.to_string())))
                .collect();
        }
    };
    // Newest first, so a file deleted twice comes back as the latest copy.
    items.sort_by_key(|i| std::cmp::Reverse(i.time_deleted));
    let mut found = Vec::new();
    let mut results = Vec::new();
    for path in paths {
        match items
            .iter()
            .position(|i| same_path(&i.original_path(), path))
        {
            Some(pos) => found.push((path.clone(), items.remove(pos))),
            None => results.push((
                path.clone(),
                Err("not found in the Recycle Bin".to_string()),
            )),
        }
    }
    // A few at a time, so there is progress to show and Cancel works; if a
    // group fails, its files are tried one by one.
    for group in found.chunks(16) {
        if !on_step(results.len()) {
            break;
        }
        let batch: Vec<_> = group.iter().map(|(_, item)| item.clone()).collect();
        let all_ok = trash::os_limited::restore_all(batch).is_ok();
        for (path, item) in group {
            let ok = all_ok
                || path.symlink_metadata().is_ok() // restored before the group failed
                || trash::os_limited::restore_all([item.clone()]).is_ok();
            let result = if ok {
                Ok(())
            } else {
                Err("restore failed".to_string())
            };
            results.push((path.clone(), result));
        }
    }
    results
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
fn restore_from_recycle_bin(
    paths: &[PathBuf],
    _on_step: &mut dyn FnMut(usize) -> bool,
) -> Vec<(PathBuf, Result<(), String>)> {
    paths
        .iter()
        .map(|p| {
            (
                p.clone(),
                Err("restoring from the trash is not supported on this system".to_string()),
            )
        })
        .collect()
}

/// Removes the `\\?\` prefix that canonicalize() adds on Windows, which the
/// Recycle Bin and people both dislike.
fn simplify(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.len() < 250 && rest.as_bytes().get(1) == Some(&b':') => {
            PathBuf::from(rest)
        }
        _ => p,
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        display(a).to_lowercase().trim_end_matches('\\')
            == display(b).to_lowercase().trim_end_matches('\\')
    } else {
        a == b
    }
}

/// Shows a path without Windows' `\\?\` prefix.
pub fn display(p: &Path) -> String {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deletes for real but claims the Recycle Bin (for tests without one).
    struct TestRemover;
    impl Remover for TestRemover {
        fn remove(&mut self, path: &Path) -> Result<(), String> {
            DeletePermanently.remove(path)
        }
        fn recoverable(&self) -> bool {
            false
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("mobe_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn touch(p: &Path, content: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn quiet() -> impl FnMut(Kind, String) {
        |_, _| {}
    }

    /// Undo and scan without progress or Cancel.
    fn undo(report: &Report, log: &mut Log) -> Undone {
        let cancel = AtomicBool::new(false);
        super::undo(
            report,
            &mut Hooks {
                log: &mut |k, l| log(k, l),
                progress: &mut |_| {},
                cancel: &cancel,
            },
        )
    }

    fn scan(root: &Path, opts: &Options) -> Scan {
        let cancel = AtomicBool::new(false);
        super::scan(
            root,
            opts,
            &mut Hooks {
                log: &mut |_, _| {},
                progress: &mut |_| {},
                cancel: &cancel,
            },
        )
    }

    fn run_ok(root: &Path, opts: &Options) -> Report {
        let root = validate(root).unwrap();
        let mut lines = Vec::new();
        let cancel = AtomicBool::new(false);
        let rep = run(
            &root,
            opts,
            0,
            &mut TestRemover,
            &mut Hooks {
                log: &mut |_, l| lines.push(l),
                progress: &mut |_| {},
                cancel: &cancel,
            },
        );
        assert_eq!(rep.errors, 0, "{lines:#?}");
        rep
    }

    /// Root files plus two levels of subfolders with clashing names.
    #[test]
    fn pulls_files_renames_duplicates_and_removes_empty_folders() {
        let root = temp_root("layout");
        for n in 0..4 {
            touch(&root.join(format!("text{n}.txt")), "root");
            touch(&root.join("Subfolder1").join(format!("text{n}.txt")), "s1");
            touch(
                &root
                    .join("Subfolder2/Subfolder1")
                    .join(format!("text{n}.txt")),
                "s2s1",
            );
        }
        touch(&root.join("Subfolder1/README"), "no extension");
        touch(&root.join("Subfolder2/Subfolder1/archive.tar.gz"), "gz");
        touch(&root.join("Subfolder2/archive.tar.gz"), "gz2");

        let report = run_ok(&root, &Options::default());
        assert_eq!(report.moves.len(), 11);
        assert_eq!(report.removed_dirs.len(), 3);
        assert_eq!(
            names(&root),
            vec![
                "README",
                "archive.tar (1).gz",
                "archive.tar.gz",
                "text0 (1).txt",
                "text0 (2).txt",
                "text0.txt",
                "text1 (1).txt",
                "text1 (2).txt",
                "text1.txt",
                "text2 (1).txt",
                "text2 (2).txt",
                "text2.txt",
                "text3 (1).txt",
                "text3 (2).txt",
                "text3.txt",
            ]
        );
        assert_eq!(fs::read_to_string(root.join("text0.txt")).unwrap(), "root");
        assert_eq!(
            fs::read_to_string(root.join("text0 (1).txt")).unwrap(),
            "s1"
        );
        assert_eq!(
            fs::read_to_string(root.join("text0 (2).txt")).unwrap(),
            "s2s1"
        );

        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(
            names(&root),
            vec![
                "Subfolder1",
                "Subfolder2",
                "text0.txt",
                "text1.txt",
                "text2.txt",
                "text3.txt"
            ]
        );
        assert_eq!(
            names(&root.join("Subfolder2")),
            vec!["Subfolder1", "archive.tar.gz"]
        );
        assert_eq!(
            fs::read_to_string(root.join("Subfolder2/Subfolder1/text3.txt")).unwrap(),
            "s2s1"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn keeps_empty_folders_when_asked() {
        let root = temp_root("keep");
        touch(&root.join("a/b/f.txt"), "x");
        let opts = Options {
            remove_empty_dirs: false,
            ..Default::default()
        };
        let report = run_ok(&root, &opts);
        assert_eq!(report.removed_dirs.len(), 0);
        assert!(root.join("a/b").is_dir());
        assert!(root.join("f.txt").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn removes_duplicates_by_content() {
        let root = temp_root("dups");
        touch(&root.join("photo.jpg"), "same bytes");
        touch(&root.join("a/photo.jpg"), "same bytes"); // same name, same content
        touch(&root.join("a/copy of photo.jpg"), "same bytes"); // other name, same content
        touch(&root.join("b/photo.jpg"), "different!"); // same name and size, other content
        touch(&root.join("b/new.txt"), "new");
        touch(&root.join("c/new2.txt"), "new"); // duplicate of a file moved earlier in the run
        let opts = Options {
            duplicates: Duplicates::Remove,
            ..Default::default()
        };
        let report = run_ok(&root, &opts);
        assert_eq!(report.duplicates.len(), 3);
        assert_eq!(names(&root), vec!["new.txt", "photo (1).jpg", "photo.jpg"]);
        assert_eq!(
            fs::read_to_string(root.join("photo (1).jpg")).unwrap(),
            "different!"
        );
        // Permanently deleted duplicates cannot come back; the rest does.
        assert_eq!(undo(&report, &mut quiet()).errors, 3);
        assert!(root.join("b/photo.jpg").is_file() && root.join("b/new.txt").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn marks_every_copy_of_a_duplicate() {
        let root = temp_root("mark");
        touch(&root.join("photo.jpg"), "same bytes");
        touch(&root.join("a/photo.jpg"), "same bytes"); // same name and content
        touch(&root.join("b/copy.jpg"), "same bytes"); // other name, same content
        touch(&root.join("c/other.jpg"), "different!"); // same size, other content
        touch(&root.join("d/x.txt"), "xx");
        touch(&root.join("e/x.txt"), "xx"); // both copies come from subfolders
        let opts = Options {
            duplicates: Duplicates::Mark,
            ..Default::default()
        };
        let report = run_ok(&root, &opts);
        assert_eq!(
            names(&root),
            vec![
                "copy_DUPLICATE.jpg",
                "other.jpg",
                "photo_DUPLICATE (1).jpg",
                "photo_DUPLICATE.jpg",
                "x_DUPLICATE (1).txt",
                "x_DUPLICATE.txt",
            ]
        );
        assert_eq!((report.marked, report.renamed, report.pulled()), (5, 2, 5));
        assert!(report.duplicates.is_empty());

        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(names(&root), vec!["a", "b", "c", "d", "e", "photo.jpg"]);
        assert_eq!(names(&root.join("e")), vec!["x.txt"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn marks_copies_that_were_both_already_in_the_folder() {
        let root = temp_root("mark_root");
        touch(&root.join("a.jpg"), "same");
        touch(&root.join("b.jpg"), "same");
        touch(&root.join("c_DUPLICATE.jpg"), "same"); // tagged by an earlier run
        touch(&root.join("d.jpg"), "diff");
        touch(&root.join("sub/e.jpg"), "same");
        let report = run_ok(
            &root,
            &Options {
                duplicates: Duplicates::Mark,
                ..Default::default()
            },
        );
        assert_eq!(
            names(&root),
            vec![
                "a_DUPLICATE.jpg",
                "b_DUPLICATE.jpg",
                "c_DUPLICATE.jpg",
                "d.jpg",
                "e_DUPLICATE.jpg"
            ]
        );
        assert_eq!((report.marked, report.renamed, report.pulled()), (3, 2, 1));
        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(
            names(&root),
            vec!["a.jpg", "b.jpg", "c_DUPLICATE.jpg", "d.jpg", "sub"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn remove_mode_never_deletes_files_already_in_the_folder() {
        let root = temp_root("remove_root");
        touch(&root.join("a.jpg"), "same");
        touch(&root.join("b.jpg"), "same");
        let report = run_ok(
            &root,
            &Options {
                duplicates: Duplicates::Remove,
                ..Default::default()
            },
        );
        assert!(report.duplicates.is_empty());
        assert_eq!(names(&root), vec!["a.jpg", "b.jpg"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_undo_cannot_put_back_is_kept() {
        // The app works with full paths; on Windows the temp folder can come as a
        // short 8.3 path (C:\Users\RUNNER~1\...), so compare against the full one.
        let root = validate(&temp_root("undo_left")).unwrap();
        touch(&root.join("sub/a.txt"), "a");
        touch(&root.join("sub/b.txt"), "b");
        let report = run_ok(&root, &Options::default());
        // Something else moves one of the files away before the undo.
        fs::rename(root.join("b.txt"), root.join("elsewhere.txt")).unwrap();
        let mut lines = Vec::new();
        let result = undo(&report, &mut |_, l| lines.push(l));
        assert_eq!(result.errors, 1);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("is no longer where MoBe Siphon put it")),
            "{lines:#?}"
        );
        assert!(root.join("sub/a.txt").is_file());
        assert!(result.left.partial);
        assert_eq!(result.left.moves.len(), 1);
        assert_eq!(result.left.moves[0].to, root.join("b.txt"));
        // Put it back by hand, then the kept part can be undone.
        fs::rename(root.join("elsewhere.txt"), root.join("b.txt")).unwrap();
        let again = undo(&result.left, &mut quiet());
        assert_eq!((again.errors, again.left.changed_anything()), (0, false));
        assert_eq!(names(&root.join("sub")), vec!["a.txt", "b.txt"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn fingerprints_agree_with_byte_for_byte() {
        let root = temp_root("prints");
        let big = |fill: u8| vec![fill; 300 * 1024];
        let mut cases: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
            ("empty", vec![], vec![]),
            ("small same", b"hello".to_vec(), b"hello".to_vec()),
            ("small different", b"hello".to_vec(), b"hellO".to_vec()),
            ("big same", big(7), big(7)),
        ];
        // Same size, different only at the start, in the middle, at the end.
        for (name, pos) in [
            ("start", 10usize),
            ("middle", 150 * 1024),
            ("end", 300 * 1024 - 1),
        ] {
            let (a, mut b) = (big(7), big(7));
            b[pos] = 8;
            cases.push((name, a, b));
        }
        let mut prints = Fingerprints::default();
        for (name, a, b) in &cases {
            let (pa, pb) = (
                root.join(format!("{name}_a")),
                root.join(format!("{name}_b")),
            );
            fs::write(&pa, a).unwrap();
            fs::write(&pb, b).unwrap();
            let size = a.len() as u64;
            let quick = prints.quick(&pa, size, &mut |_, _, _| true).unwrap();
            let same = prints
                .same(&pa, &pb, size, quick, &mut |_, _, _| true)
                .unwrap();
            assert_eq!(same, files_equal(&pa, &pb).unwrap(), "case {name}");
        }
        // A moved file keeps its fingerprints (no new read needed).
        let (from, to) = (root.join("big same_a"), root.join("moved"));
        fs::rename(&from, &to).unwrap();
        prints.moved(&from, &to, false);
        assert!(prints.quick.contains_key(&to) && prints.full.contains_key(&to));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empty_files_are_not_duplicates() {
        for mode in [Duplicates::Remove, Duplicates::Mark] {
            let root = temp_root("empty_files");
            touch(&root.join("a.txt"), "");
            touch(&root.join("b.txt"), "");
            touch(&root.join("sub/c.txt"), "");
            touch(&root.join("sub/a.txt"), "");
            let report = run_ok(
                &root,
                &Options {
                    duplicates: mode,
                    ..Default::default()
                },
            );
            assert_eq!(
                (report.duplicates.len(), report.marked, report.pulled()),
                (0, 0, 2)
            );
            assert_eq!(names(&root), vec!["a (1).txt", "a.txt", "b.txt", "c.txt"]);
            fs::remove_dir_all(&root).unwrap();
        }
    }

    /// Big files that only differ in the middle share their quick fingerprint.
    #[test]
    fn finds_the_right_copy_among_look_alikes() {
        let root = temp_root("look_alikes");
        let file = |middle: &str| format!("{}{middle}{}", "x".repeat(200_000), "x".repeat(200_000));
        touch(&root.join("one.bin"), &file("1"));
        touch(&root.join("two.bin"), &file("2"));
        touch(&root.join("sub/copy of two.bin"), &file("2"));
        touch(&root.join("sub/other copy of two.bin"), &file("2"));
        touch(&root.join("sub/three.bin"), &file("3"));
        let report = run_ok(
            &root,
            &Options {
                duplicates: Duplicates::Mark,
                ..Default::default()
            },
        );
        assert_eq!(report.marked, 3);
        assert_eq!(
            names(&root),
            vec![
                "copy of two_DUPLICATE.bin",
                "one.bin",
                "other copy of two_DUPLICATE.bin",
                "three.bin",
                "two_DUPLICATE.bin",
            ]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// Every file below `root` with its content.
    fn tree(root: &Path) -> Vec<(String, String)> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
            for e in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                let name = e
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if e.is_dir() {
                    out.push((format!("{name}/"), String::new()));
                    walk(&e, root, out);
                } else {
                    out.push((name, fs::read_to_string(&e).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    fn mixed_folder(name: &str) -> PathBuf {
        let root = temp_root(name);
        touch(&root.join("photo.jpg"), "same");
        touch(&root.join("song.mp3"), "la la");
        touch(&root.join("a/photo.jpg"), "same");
        touch(&root.join("a/b/photo.jpg"), "other");
        touch(&root.join("a/b/notes"), "n");
        touch(&root.join("c/film.mp4"), "film");
        touch(&root.join("c/copy.mp4"), "film");
        touch(&root.join("c/desktop.ini"), "junk");
        fs::create_dir_all(root.join("empty/inside")).unwrap();
        validate(&root).unwrap()
    }

    fn plan_ok(root: &Path, opts: &Options) -> Plan {
        let cancel = AtomicBool::new(false);
        let mut log = |k: Kind, l: String| assert!(k != Kind::Error, "{l}");
        plan(
            root,
            opts,
            0,
            &mut Hooks {
                log: &mut log,
                progress: &mut |_| {},
                cancel: &cancel,
            },
        )
    }

    fn approve<'a>(items: impl IntoIterator<Item = &'a PlanItem>) -> Approved {
        let mut a = Approved::default();
        for i in items {
            a.paths.insert(i.source.clone());
            if matches!(i.action, Action::RemoveDuplicate { .. }) {
                a.removals.insert(i.source.clone());
            }
        }
        a
    }

    #[test]
    fn preview_changes_nothing_and_matches_the_run() {
        for duplicates in [Duplicates::Keep, Duplicates::Remove, Duplicates::Mark] {
            for (sort, prefix) in [(false, ""), (true, ""), (true, "{folder}-{n} ")] {
                let root = mixed_folder("preview");
                let opts = Options {
                    duplicates,
                    prefix: prefix.into(),
                    sort: sort.then(default_categories),
                    ..Default::default()
                };
                let before = tree(&root);
                let plan = plan_ok(&root, &opts);
                assert_eq!(tree(&root), before);

                // Working out the result from the preview gives what the run does.
                let mut expected: HashMap<PathBuf, String> = HashMap::new();
                for (name, content) in before.iter().filter(|(n, _)| !n.ends_with('/')) {
                    expected.insert(root.join(name), content.clone());
                }
                let mut arrived = HashMap::new();
                let mut folders = 0;
                for i in &plan.items {
                    match &i.action {
                        Action::Pull { to } | Action::Change { to } => {
                            arrived.insert(to.clone(), expected.remove(&i.source).unwrap());
                        }
                        Action::RemoveDuplicate { .. } => {
                            expected.remove(&i.source).unwrap();
                        }
                        Action::RemoveFolder => folders += 1,
                    }
                }
                expected.remove(&root.join("c/desktop.ini"));
                expected.extend(arrived);
                assert_eq!(folders, 5);

                let approved = Options {
                    approved: Some(approve(&plan.items)),
                    ..opts
                };
                let report = run_ok(&root, &approved);
                let after: HashMap<PathBuf, String> = tree(&root)
                    .into_iter()
                    .filter(|(n, _)| !n.ends_with('/'))
                    .map(|(n, c)| (root.join(n), c))
                    .collect();
                assert_eq!(after, expected, "{duplicates:?} sort={sort} {prefix}");
                assert_eq!(report.removed_dirs.len(), 5);
                fs::remove_dir_all(&root).unwrap();
            }
        }
    }

    #[test]
    fn unticked_items_and_new_files_are_left_alone() {
        let root = mixed_folder("untick");
        let opts = Options {
            duplicates: Duplicates::Remove,
            sort: Some(default_categories()),
            ..Default::default()
        };
        let plan = plan_ok(&root, &opts);
        let keep =
            ["song.mp3", "a/b/photo.jpg", "c/copy.mp4", "empty/inside"].map(|p| root.join(p));
        let approved = approve(plan.items.iter().filter(|i| !keep.contains(&i.source)));
        // These turn up while the preview is open.
        touch(&root.join("c/new.txt"), "new");
        touch(&root.join("new.jpg"), "new");
        run_ok(
            &root,
            &Options {
                approved: Some(approved),
                ..opts
            },
        );
        let left: Vec<String> = tree(&root).into_iter().map(|(n, _)| n).collect();
        assert_eq!(
            left,
            vec![
                "Images/",
                "Images/photo.jpg",
                "Movies/",
                "Movies/film.mp4",
                "a/",
                "a/b/",
                "a/b/photo.jpg",
                "c/",
                "c/copy.mp4",
                "c/desktop.ini",
                "c/new.txt",
                "empty/",
                "empty/inside/",
                "new.jpg",
                "notes",
                "song.mp3",
            ]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// A file shown as "move" is never deleted, even if it became a duplicate.
    #[test]
    fn only_previewed_duplicates_are_removed() {
        let root = temp_root("became_dup");
        touch(&root.join("sub/a.txt"), "text");
        let root = validate(&root).unwrap();
        let opts = Options {
            duplicates: Duplicates::Remove,
            ..Default::default()
        };
        let plan = plan_ok(&root, &opts);
        touch(&root.join("b.txt"), "text");
        let report = run_ok(
            &root,
            &Options {
                approved: Some(approve(&plan.items)),
                ..opts
            },
        );
        assert!(report.duplicates.is_empty());
        assert_eq!(names(&root), vec!["a.txt", "b.txt"]);
        fs::remove_dir_all(&root).unwrap();
    }

    /// Fingerprints from the preview are reused, but not for changed files.
    #[test]
    fn a_file_changed_after_the_preview_is_read_again() {
        let root = temp_root("changed");
        touch(&root.join("a.txt"), "text");
        touch(&root.join("sub/b.txt"), "text");
        let root = validate(&root).unwrap();
        let opts = Options {
            duplicates: Duplicates::Remove,
            ..Default::default()
        };
        let plan = plan_ok(&root, &opts);
        assert!(plan.prints.quick.contains_key(&root.join("sub/b.txt")));
        std::thread::sleep(std::time::Duration::from_millis(20));
        touch(&root.join("sub/b.txt"), "TEXT");
        let opts = Options {
            approved: Some(approve(&plan.items)),
            ..opts
        };
        let cancel = AtomicBool::new(false);
        let mut hooks = Hooks {
            log: &mut |_, _| {},
            progress: &mut |_| {},
            cancel: &cancel,
        };
        let report = run_with(
            &root,
            &opts,
            1,
            plan.prints,
            None,
            &mut TestRemover,
            &mut hooks,
        );
        assert!(report.duplicates.is_empty());
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "TEXT");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn filters_by_type_size_and_folder() {
        let with = |filters: Filters| {
            let root = temp_root("filters");
            touch(&root.join("top.nfo"), "already here");
            touch(&root.join("film/film.MP4"), &"x".repeat(3 << 20));
            touch(&root.join("film/film.nfo"), "info");
            touch(&root.join("film/Sample/small.mp4"), "tiny");
            touch(&root.join("film/readme"), "");
            let opts = Options {
                filters: Some(filters),
                ..Default::default()
            };
            let count = scan(&root, &opts).files;
            let report = run_ok(&root, &opts);
            assert_eq!(report.pulled(), count);
            let result = (names(&root), report.filtered);
            fs::remove_dir_all(&root).unwrap();
            result
        };
        let only = Filters {
            types: TypeFilter::Only,
            extensions: ".mp4".into(),
            ..Default::default()
        };
        assert_eq!(
            with(only.clone()),
            (
                vec![
                    "film".into(),
                    "film.MP4".into(),
                    "small.mp4".into(),
                    "top.nfo".into()
                ],
                2
            )
        );
        let skip = Filters {
            types: TypeFilter::Skip,
            ..only.clone()
        };
        assert_eq!(
            with(skip),
            (
                vec![
                    "film".into(),
                    "film.nfo".into(),
                    "readme".into(),
                    "top.nfo".into()
                ],
                2
            )
        );
        let big = Filters {
            min_mb: 1.0,
            ..Default::default()
        };
        assert_eq!(
            with(big),
            (vec!["film".into(), "film.MP4".into(), "top.nfo".into()], 3)
        );
        let small = Filters {
            max_mb: 1.0,
            ..Default::default()
        };
        assert_eq!(with(small).1, 1);
        let folder = Filters {
            skip_folders: "extras, sample".into(),
            ..only
        };
        assert_eq!(
            with(folder),
            (vec!["film".into(), "film.MP4".into(), "top.nfo".into()], 2)
        );
        // "Only these types" with nothing filled in doesn't leave everything behind.
        let blank = Filters {
            types: TypeFilter::Only,
            ..Default::default()
        };
        assert_eq!(with(blank).1, 0);
    }

    #[test]
    fn duplicate_tag_is_added_once() {
        assert_eq!(with_tag("a.jpg"), "a_DUPLICATE.jpg");
        assert_eq!(with_tag("README"), "README_DUPLICATE");
        assert_eq!(with_tag("a_DUPLICATE.jpg"), "a_DUPLICATE.jpg");
        assert_eq!(with_tag("a_DUPLICATE (2).jpg"), "a_DUPLICATE (2).jpg");
        assert_eq!(with_tag("a (2).jpg"), "a (2)_DUPLICATE.jpg");
    }

    #[test]
    fn adds_prefix_and_suffix() {
        let root = temp_root("rename");
        touch(&root.join("Vacation/IMG_1.jpg"), "1");
        touch(&root.join("Vacation/notes"), "2");
        touch(&root.join("keep.txt"), "3");
        let opts = Options {
            prefix: "{folder} - ".into(),
            suffix: "_{n}".into(),
            ..Default::default()
        };
        let report = run_ok(&root, &opts);
        assert_eq!(
            names(&root),
            vec![
                "Vacation - IMG_1_001.jpg",
                "Vacation - notes_002",
                "keep.txt"
            ]
        );
        undo(&report, &mut quiet());
        assert_eq!(names(&root.join("Vacation")), vec!["IMG_1.jpg", "notes"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sorts_by_type_and_leaves_sorting_folders_alone() {
        let root = temp_root("sort");
        touch(&root.join("a.JPG"), "1");
        touch(&root.join("sub/b.mp3"), "2");
        touch(&root.join("sub/c.xyz"), "3");
        touch(&root.join("Images/old.png"), "4");
        let opts = Options {
            sort: Some(default_categories()),
            ..Default::default()
        };
        let report = run_ok(&root, &opts);
        assert_eq!(names(&root), vec!["Images", "Music", "c.xyz"]);
        assert_eq!(names(&root.join("Images")), vec!["a.JPG", "old.png"]);
        assert_eq!(names(&root.join("Music")), vec!["b.mp3"]);
        assert_eq!(report.sorted, 2);
        assert_eq!(report.created_dirs.len(), 1); // Images already existed

        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(names(&root), vec!["Images", "a.JPG", "sub"]);
        assert_eq!(names(&root.join("sub")), vec!["b.mp3", "c.xyz"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empty_folders_with_no_files_are_removed_and_restored() {
        let root = temp_root("empty");
        fs::create_dir_all(root.join("a/b/c")).unwrap();
        let report = run_ok(&root, &Options::default());
        assert!(names(&root).is_empty());
        undo(&report, &mut quiet());
        assert!(root.join("a/b/c").is_dir());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Uses the real trash, so the folder lives under $HOME (same disk as the trash).
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn duplicates_come_back_from_the_recycle_bin() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let root = PathBuf::from(home).join(format!("mobe_trash_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        touch(&root.join("x.txt"), "dup");
        touch(&root.join("sub/x copy.txt"), "dup");
        touch(&root.join("sub/deeper/x again.txt"), "dup");
        let opts = Options {
            duplicates: Duplicates::Remove,
            ..Default::default()
        };
        let root = validate(&root).unwrap();
        let cancel = AtomicBool::new(false);
        let mut hooks = Hooks {
            log: &mut |_, _| {},
            progress: &mut |_| {},
            cancel: &cancel,
        };
        let report = run(&root, &opts, 3, &mut RecycleBin, &mut hooks);
        assert_eq!((report.errors, report.duplicates.len()), (0, 2));
        assert!(!root.join("sub").exists());
        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(
            fs::read_to_string(root.join("sub/x copy.txt")).unwrap(),
            "dup"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_linked_folders() {
        let outside = temp_root("outside");
        touch(&outside.join("secret.txt"), "x");
        let root = temp_root("links");
        fs::create_dir_all(root.join("sub")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("sub/link")).unwrap();
        let report = run_ok(&root, &Options::default());
        assert_eq!(report.moves.len(), 0);
        assert!(outside.join("secret.txt").exists());
        assert!(root.join("sub/link").exists());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn rejects_bad_paths() {
        assert!(validate(Path::new("")).is_err());
        assert!(validate(Path::new("/definitely/not/here")).is_err());
        assert!(validate(Path::new("/")).is_err());
        let root = temp_root("file");
        touch(&root.join("f.txt"), "");
        assert!(validate(&root.join("f.txt")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn junk_files_are_not_pulled_and_do_not_keep_folders() {
        let root = temp_root("junk");
        touch(&root.join("a/Thumbs.db"), "x");
        touch(&root.join("a/desktop.ini"), "x");
        touch(&root.join("a/photo.jpg"), "1");
        touch(&root.join("b/desktop.ini"), "x");
        touch(&root.join("desktop.ini"), "root's own");
        assert_eq!(
            scan(&root, &Options::default()),
            Scan {
                special: None,
                files: 1,
                folders: 2
            }
        );
        let report = run_ok(&root, &Options::default());
        assert_eq!(report.moves.len(), 1);
        assert_eq!(report.removed_dirs.len(), 2);
        assert_eq!(names(&root), vec!["desktop.ini", "photo.jpg"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_skips_sorting_folders_and_links() {
        let root = temp_root("scan");
        touch(&root.join("a/1.txt"), "1");
        touch(&root.join("a/b/2.txt"), "2");
        touch(&root.join("Images/3.jpg"), "3");
        touch(&root.join("top.txt"), "4");
        assert_eq!(
            scan(&root, &Options::default()),
            Scan {
                special: None,
                files: 3,
                folders: 3
            }
        );
        let sorting = Options {
            sort: Some(default_categories()),
            ..Default::default()
        };
        assert_eq!(
            scan(&root, &sorting),
            Scan {
                special: None,
                files: 2,
                folders: 2
            }
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cancel_stops_and_what_was_done_can_be_undone() {
        let root = temp_root("cancel");
        for i in 0..10 {
            touch(&root.join(format!("sub/f{i}.txt")), "x");
        }
        let root = validate(&root).unwrap();
        let cancel = AtomicBool::new(false);
        let mut progress = Vec::new();
        let mut on_progress = |p: &Progress| {
            if progress.last() != Some(&p.done) {
                progress.push(p.done);
            }
            assert_eq!((p.stage, p.total), (Stage::Moving, 10));
            if p.done == 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        let report = {
            let mut hooks = Hooks {
                log: &mut |_, _| {},
                progress: &mut on_progress,
                cancel: &cancel,
            };
            run(&root, &Options::default(), 10, &mut TestRemover, &mut hooks)
        };
        assert!(report.canceled);
        assert_eq!(report.moves.len(), 3);
        assert_eq!(progress, vec![0, 1, 2, 3]);
        assert!(root.join("sub").is_dir()); // not removed: it still has files
        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(names(&root.join("sub")).len(), 10);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn every_stage_reports_progress() {
        let root = temp_root("stages");
        touch(&root.join("a.jpg"), "same");
        touch(&root.join("b.txt"), "b");
        touch(&root.join("sub/c.jpg"), "same");
        touch(&root.join("sub/d.mp3"), "d");
        let root = validate(&root).unwrap();
        let opts = Options {
            duplicates: Duplicates::Mark,
            sort: Some(default_categories()),
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut seen: Vec<Progress> = Vec::new();
        let mut on_progress = |p: &Progress| {
            assert!(p.stage == Stage::Counting || p.done <= p.total, "{p:?}");
            seen.push(p.clone());
        };
        let mut hooks = Hooks {
            log: &mut |_, _| {},
            progress: &mut on_progress,
            cancel: &cancel,
        };
        let found = super::scan(&root, &opts, &mut hooks);
        let report = run(&root, &opts, found.files, &mut TestRemover, &mut hooks);
        assert_eq!(super::undo(&report, &mut hooks).errors, 0);

        let mut stages: Vec<Stage> = seen.iter().map(|p| p.stage).collect();
        stages.dedup();
        use Stage::*;
        assert_eq!(
            stages,
            vec![Counting, Checking, Moving, Sorting, PuttingBack]
        );
        for (stage, total) in [(Checking, 2), (Moving, 2), (Sorting, 4)] {
            assert!(
                seen.iter()
                    .filter(|p| p.stage == stage)
                    .all(|p| p.total == total)
            );
        }
        assert!(seen.iter().any(|p| p.read.is_some()));
        fs::remove_dir_all(&root).unwrap();
    }

    /// Canceling in the middle of reading a large file must not move that file.
    #[test]
    fn cancel_works_while_a_large_file_is_read() {
        let root = temp_root("cancel_read");
        let big = "x".repeat(5 << 20);
        touch(&root.join("a.bin"), &big);
        touch(&root.join("sub/b.bin"), &big);
        let root = validate(&root).unwrap();
        for mode in [Duplicates::Mark, Duplicates::Remove] {
            let cancel = AtomicBool::new(false);
            let mut last_read = 0;
            let mut on_progress = |p: &Progress| {
                if let Some((read, size)) = p.read {
                    assert_eq!(size, 5 << 20);
                    last_read = read;
                    if read >= 2 << 20 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            };
            let opts = Options {
                duplicates: mode,
                ..Default::default()
            };
            let mut hooks = Hooks {
                log: &mut |_, _| {},
                progress: &mut on_progress,
                cancel: &cancel,
            };
            let report = run(&root, &opts, 1, &mut TestRemover, &mut hooks);
            assert!(report.canceled && !report.changed_anything());
            assert_eq!(report.errors, 0);
            assert_eq!(last_read, 2 << 20); // stopped there, not at the end
            assert!(root.join("sub/b.bin").is_file());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_canceled_undo_can_be_continued() {
        let root = temp_root("cancel_undo");
        for i in 0..10 {
            touch(&root.join(format!("sub/f{i}.txt")), "x");
        }
        let report = run_ok(&root, &Options::default());
        let cancel = AtomicBool::new(false);
        let mut on_progress = |p: &Progress| {
            if p.done == 4 {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        let first = super::undo(
            &report,
            &mut Hooks {
                log: &mut |_, _| {},
                progress: &mut on_progress,
                cancel: &cancel,
            },
        );
        assert_eq!((first.errors, first.left.moves.len()), (0, 5));
        assert_eq!(names(&root.join("sub")).len(), 5);
        // Same order as before, so continuing works like the original undo.
        assert_eq!(first.left.moves[0].from, report.moves[0].from);
        let second = undo(&first.left, &mut quiet());
        assert_eq!((second.errors, second.left.changed_anything()), (0, false));
        assert_eq!(names(&root), vec!["sub"]);
        assert_eq!(names(&root.join("sub")).len(), 10);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn report_survives_saving() {
        let report = Report {
            root: "/x".into(),
            moves: vec![Move {
                from: "/x/a/b".into(),
                to: "/x/b".into(),
            }],
            ..Default::default()
        };
        let back: Report = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(back.moves[0].from, PathBuf::from("/x/a/b"));
    }

    #[test]
    fn name_helpers() {
        assert_eq!(split_name("a.tar.gz"), ("a.tar", ".gz"));
        assert_eq!(split_name(".env"), (".env", ""));
        assert_eq!(clean_name(" a<b>:c? "), "abc");
    }

    /// Files that get marked, renamed, moved twice and take over each other's names.
    fn tricky_tree(name: &str) -> PathBuf {
        let root = temp_root(name);
        touch(&root.join("photo.jpg"), "same");
        touch(&root.join("notes.txt"), "here");
        touch(&root.join("a/photo.jpg"), "same");
        touch(&root.join("a/deep/notes.txt"), "deep");
        touch(&root.join("b/photo.jpg"), "other");
        touch(&root.join("b/x"), "same");
        touch(&root.join("c/photo.jpg"), "third");
        fs::create_dir_all(root.join("empty/inside")).unwrap();
        validate(&root).unwrap()
    }

    /// Does the job, but stops dead (like a crash) at the `stop`th log line.
    /// Returns None if it did.
    fn crash_at<T>(stop: usize, job: impl FnOnce(&mut Hooks) -> T) -> Option<T> {
        let cancel = AtomicBool::new(false);
        let mut lines = 0;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            job(&mut Hooks {
                log: &mut |_, _| {
                    lines += 1;
                    if lines == stop {
                        // Like panic!, but without a message in the test output.
                        std::panic::resume_unwind(Box::new("crash"));
                    }
                },
                progress: &mut |_| {},
                cancel: &cancel,
            })
        }))
        .ok()
    }

    /// Stops a run after every one of its steps, and checks that what was written
    /// down is enough to put everything back.
    #[test]
    fn a_crash_in_the_middle_of_a_run_can_be_undone() {
        let opts = Options {
            duplicates: Duplicates::Mark,
            sort: Some(default_categories()),
            ..Default::default()
        };
        let mut all_steps = Vec::new();
        // The first round isn't stopped, to learn all the steps.
        for stop in 0.. {
            let root = tricky_tree("crash_run");
            let records = temp_root("crash_run_records");
            let before = tree(&root);
            let mut journal = Journal::start(&records, &root, false).unwrap();
            let done = crash_at(stop, |hooks| {
                let j = Some(&mut journal);
                let prints = Fingerprints::default();
                run_with(&root, &opts, 0, prints, j, &mut TestRemover, hooks)
            });
            let file = journal.path().to_path_buf();
            drop(journal);
            let mut text = fs::read_to_string(&file).unwrap();
            let written = text.lines().count();
            if let Some(report) = &done {
                let left = crate::journal::left_behind(&records);
                let entry = left[0].1.as_ref().unwrap();
                assert_eq!(entry.report.moves, report.moves);
                let counts = |r: &Report| (r.pulled(), r.sorted, r.renamed, r.marked);
                assert_eq!(counts(&entry.report), counts(report));
                if stop > 0 {
                    assert!(stop > 10, "only {stop} steps");
                    break;
                }
                all_steps = text.lines().map(str::to_string).collect();
            }

            // Also when the next step was written down but not done yet.
            if stop % 2 == 1
                && let Some(next) = all_steps.get(written)
            {
                text += next;
                fs::write(&file, text).unwrap();
            }
            if let Some(entry) = &crate::journal::left_behind(&records)[0].1 {
                let mut lines = Vec::new();
                let undone = undo(&entry.report, &mut |_, l| lines.push(l));
                assert_eq!(undone.errors, 0, "stopped at {stop}: {lines:#?}");
                assert!(!undone.left.changed_anything());
            }
            assert_eq!(tree(&root), before, "stopped at {stop}");
        }
        let _ = fs::remove_dir_all(temp_root("crash_run"));
        let _ = fs::remove_dir_all(temp_root("crash_run_records"));
    }

    #[test]
    fn a_crash_in_the_middle_of_an_undo_can_be_continued() {
        let opts = Options {
            duplicates: Duplicates::Mark,
            sort: Some(default_categories()),
            ..Default::default()
        };
        for stop in 1.. {
            let root = tricky_tree("crash_undo");
            let before = tree(&root);
            let mut report = run_ok(&root, &opts);
            report.undoing = true; // as in the saved history
            let finished = crash_at(stop, |hooks| super::undo(&report, hooks)).is_some();
            let mut lines = Vec::new();
            let undone = undo(&report, &mut |_, l| lines.push(l));
            assert_eq!(undone.errors, 0, "stopped at {stop}: {lines:#?}");
            assert!(!undone.left.changed_anything());
            assert_eq!(tree(&root), before, "stopped at {stop}");
            if finished {
                assert!(stop > 8, "only {stop} steps");
                break;
            }
        }
        let _ = fs::remove_dir_all(temp_root("crash_undo"));
    }

    #[test]
    fn protects_system_folders_and_everything_in_them() {
        let base = if cfg!(windows) { "C:\\" } else { "/" };
        let p = |s: &str| Path::new(base).join(s);
        let homes = [p("Users/me")];
        let system = [p("Windows"), p("Program Files"), p("Users/me/AppData")];
        let temp = p("Users/me/AppData/Local/Temp");
        let refused = |s: &str| protects(&p(s), &homes, &system, Some(&temp));
        for s in [
            "",
            "Users",
            "Users/me",
            "Windows",
            "Windows/System32/drivers",
            "Program Files/App",
            "Users/me/AppData",
            "Users/me/AppData/Roaming/App",
            "Users/me/AppData/Local/Temp",
        ] {
            assert!(refused(s), "{s} should be refused");
        }
        for s in [
            "Users/me/Downloads",
            "Users/me/Desktop/Windows",
            "Program Files Backup",
            "Users/me/AppData/Local/Temp/unzipped",
        ] {
            assert!(!refused(s), "{s} should be allowed");
        }
        if cfg!(windows) {
            assert!(refused("WINDOWS/system32"));
        }
        // A temp folder in an odd place doesn't open anything up.
        assert!(protects(&p("Windows/x"), &homes, &system, Some(&p(""))));
    }

    #[test]
    fn notices_programs_and_projects() {
        let root = temp_root("special");
        let opts = Options::default();
        touch(&root.join("a/setup.exe"), "");
        touch(&root.join("a/b/photo.jpg"), "");
        assert_eq!(scan(&root, &opts).special, None);
        touch(&root.join("a/b/App.EXE"), "");
        touch(&root.join("a/b/lib.dll"), "");
        let program = Special::Program(root.join("a/b"));
        assert_eq!(scan(&root, &opts).special, Some(program));
        fs::create_dir(root.join(".git")).unwrap();
        let project = Special::Project(root.clone());
        assert_eq!(scan(&root, &opts).special, Some(project));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pulls_up_within_each_subfolder() {
        let root = temp_root("each");
        touch(&root.join("top.txt"), "top");
        touch(&root.join("S1/disc/a.mkv"), "a1");
        touch(&root.join("S1/disc/b.txt"), "same");
        touch(&root.join("S1/b2.txt"), "same");
        touch(&root.join("S2/x/y/a.mkv"), "a2");
        touch(&root.join("S2/x/b.txt"), "same"); // a copy, but of a file in S1
        touch(&root.join("Extras/x/c.txt"), "c");
        let root = validate(&root).unwrap();
        let before = tree(&root);
        let opts = Options {
            each_subfolder: true,
            duplicates: Duplicates::Mark,
            prefix: "{n} ".into(),
            sort: Some(vec![Category::new("Movies", "mkv")]),
            filters: Some(Filters {
                skip_folders: "extras".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(scan(&root, &opts).files, 4);
        let cancel = AtomicBool::new(false);
        let plan = plan(
            &root,
            &opts,
            4,
            &mut Hooks {
                log: &mut |_, _| {},
                progress: &mut |_| {},
                cancel: &cancel,
            },
        );
        assert_eq!(tree(&root), before);

        let report = run_ok(&root, &opts);
        let files: Vec<String> = tree(&root)
            .into_iter()
            .map(|(name, _)| name)
            .filter(|n| !n.ends_with('/'))
            .collect();
        assert_eq!(
            files,
            [
                "Extras/x/c.txt",
                "S1/002 b_DUPLICATE.txt",
                "S1/Movies/001 a.mkv",
                "S1/b2_DUPLICATE.txt",
                "S2/001 b.txt",
                "S2/Movies/002 a.mkv",
                "top.txt",
            ]
        );
        assert_eq!((report.pulled(), report.sorted, report.renamed), (4, 2, 1));
        let mut counted = report.clone();
        counted.count_moves();
        assert_eq!(
            (counted.pulled(), counted.sorted, counted.renamed),
            (4, 2, 1)
        );
        // The preview said the same.
        let pulls = |i: &&PlanItem| matches!(i.action, Action::Pull { .. });
        assert_eq!(plan.items.iter().filter(pulls).count(), 4);
        for item in &plan.items {
            if let Action::Pull { to } | Action::Change { to } = &item.action {
                assert!(to.exists(), "{}", display(to));
            }
        }

        assert_eq!(undo(&report, &mut quiet()).errors, 0);
        assert_eq!(tree(&root), before);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn filters_by_name() {
        let wants = |by_name, names: &str, file: &str| {
            let f = Filters {
                by_name,
                names: names.into(),
                ..Default::default()
            };
            f.wants(Path::new(file))
        };
        use TypeFilter::{All, Only, Skip};
        assert!(!wants(Skip, "*sample*", "a/My.Sample.mkv"));
        assert!(!wants(Skip, "sample", "a/My.Sample.mkv"));
        assert!(wants(Skip, "sample", "Sample/film.mkv")); // only the file's own name
        assert!(wants(Only, "x, IMG_????.jpg", "img_0001.JPG"));
        assert!(!wants(Only, "IMG_????.jpg", "img_00012.jpg"));
        assert!(wants(Only, "*a*b*c", "xxaxabxbc"));
        assert!(!wants(Only, "*a*b*c", "xxaxabxb"));
        assert!(wants(Only, " ", "x")); // nothing typed yet: no filter
        assert!(wants(All, "x", "y") && wants(Only, "*", "y"));
        assert!(wants(Only, "Été*", "été 2026.jpg"));
    }

    #[test]
    fn filters_by_date() {
        let root = temp_root("dates");
        let day = |d: &str| {
            let noon = parse_day(d).unwrap().unwrap().and_hms_opt(12, 0, 0);
            let local = noon.unwrap().and_local_timezone(chrono::Local).unwrap();
            std::time::SystemTime::from(local)
        };
        let file = |name: &str, date: std::time::SystemTime| {
            let p = root.join(name);
            touch(&p, "x");
            let f = fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(date).unwrap();
            p
        };
        let old = file("old", day("2020-05-10"));
        let new = file("new", std::time::SystemTime::now());
        let with = |dates, from: &str, to: &str| Filters {
            dates,
            days: 7,
            from: from.into(),
            to: to.into(),
            ..Default::default()
        };
        let newer = with(DateFilter::Newer, "", "");
        assert!(newer.wants(&new) && !newer.wants(&old));
        let older = with(DateFilter::Older, "", "");
        assert!(!older.wants(&new) && older.wants(&old));
        for (from, to, wanted) in [
            ("2020-05-10", "2020-05-10", true),
            ("2020-05-11", "", false),
            ("", "2020-05-09", false),
            (" 2020-01-01", "", true),
            ("", "", true),
            ("soon", "", false),
        ] {
            let f = with(DateFilter::Between, from, to);
            assert_eq!(f.wants(&old), wanted, "{from} to {to}");
        }
        let problem = |from, to| with(DateFilter::Between, from, to).problem();
        assert!(problem("2020-01-01", "").is_none());
        assert!(problem("2020-13-01", "").is_some());
        assert!(problem("2020-02-01", "2020-01-01").is_some());
        fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;

    /// Many different small files that all have the same size.
    #[test]
    #[ignore]
    fn bench_same_size() {
        let root = std::env::temp_dir().join("mobe_bench_small");
        let _ = fs::remove_dir_all(&root);
        for i in 0..20_000 {
            let p = root.join(format!("d{:03}/f{i}.txt", i % 200));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, format!("{:08}", i / 2)).unwrap(); // every file has one copy
        }
        let root = validate(&root).unwrap();
        let cancel = AtomicBool::new(false);
        let opts = Options {
            duplicates: Duplicates::Mark,
            ..Default::default()
        };
        let start = Instant::now();
        let report = run(
            &root,
            &opts,
            20_000,
            &mut DeletePermanently,
            &mut Hooks {
                log: &mut |_, _| {},
                progress: &mut |_| {},
                cancel: &cancel,
            },
        );
        println!(
            "BENCH same size: {:.2?}, {} pulled, {} marked, {} errors",
            start.elapsed(),
            report.pulled(),
            report.marked,
            report.errors
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// `cargo test --release bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_duplicates() {
        let root = std::env::temp_dir().join("mobe_bench");
        let _ = fs::remove_dir_all(&root);
        // 600 different files of the same size (1 MB) spread over 30 folders,
        // plus 3 copies each of 5 files of 50 MB.
        let mut seed = 12345u64;
        let mut rnd = |buf: &mut [u8]| {
            for b in buf.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *b = seed as u8;
            }
        };
        let mut buf = vec![0u8; 1 << 20];
        for i in 0..600 {
            rnd(&mut buf[..4096]); // differ only near the start, same size
            let p = root.join(format!("f{:02}/file{i}.bin", i % 30));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, &buf).unwrap();
        }
        let mut big = vec![0u8; 50 << 20];
        for v in 0..5 {
            rnd(&mut big[..1 << 16]);
            for c in 0..3 {
                let p = root.join(format!("v{c}/video{v}.mp4"));
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, &big).unwrap();
            }
        }
        let root = validate(&root).unwrap();
        let cancel = AtomicBool::new(false);
        let opts = Options {
            duplicates: Duplicates::Mark,
            ..Default::default()
        };
        let start = Instant::now();
        let report = run(
            &root,
            &opts,
            615,
            &mut DeletePermanently,
            &mut Hooks {
                log: &mut |_, _| {},
                progress: &mut |_| {},
                cancel: &cancel,
            },
        );
        println!(
            "BENCH: {:.2?} for {} files, {} marked, {} errors",
            start.elapsed(),
            report.pulled(),
            report.marked,
            report.errors
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
