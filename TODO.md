# To do

Ideas for later versions, most useful first.

- **Preview before moving.** Show what a run would do (files moved, renames,
  duplicates, folders removed) and allow unticking items before it starts.
- **Filters.** Pull up only some files, or skip some, by type, size or folder
  name.
- **Saved profiles.** Named sets of options, picked from the toolbar, such as
  "Photos: sort and mark duplicates".
- **Watched folders.** Pull files up automatically when new subfolders appear.
  Only after the preview and filters, and it must wait until files are fully
  written.
- **Faster duplicate check with very many same-size files.** Each file is
  compared with a list of all others of its size, which gets slow with tens of
  thousands of them. Look the fingerprint up directly instead.
- **Empty files in the duplicate check.** All empty (0-byte) files count as
  duplicates of each other. Leave them alone instead?
