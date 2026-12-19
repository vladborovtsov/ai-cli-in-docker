use crate::config::{resolve_path, ProfileStore};
use std::fs;
use std::path::{Path, PathBuf};

/// Entry displayed inside the interactive directory browser list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirPickerEntry {
    /// Select the directory currently being browsed.
    UseCurrent,
    /// Navigate to the parent directory (`..`).
    Parent,
    /// A child subdirectory inside `current_dir`.
    Subdir { name: String, path: PathBuf },
}

/// Reusable interactive directory browser component for ratatui modals/views.
#[derive(Debug, Clone)]
pub struct DirPicker {
    pub current_dir: PathBuf,
    pub all_subdirs: Vec<(String, PathBuf)>,
    pub filter: String,
    pub show_hidden: bool,
    pub selected: usize,
    pub read_error: Option<String>,
}

impl DirPicker {
    /// Opens the directory picker at `start` (falling back to the nearest existing ancestor,
    /// then `fallback_dir`).
    pub fn open(start: Option<&Path>, fallback_dir: &Path) -> Self {
        let initial = start
            .and_then(nearest_existing_dir)
            .or_else(|| nearest_existing_dir(fallback_dir))
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut picker = Self {
            current_dir: resolve_path(&initial),
            all_subdirs: Vec::new(),
            filter: String::new(),
            show_hidden: false,
            selected: 0,
            read_error: None,
        };
        picker.reload();
        picker
    }

    pub fn reload(&mut self) {
        self.all_subdirs.clear();
        self.read_error = None;
        self.filter.clear();
        self.selected = 0;

        match fs::read_dir(&self.current_dir) {
            Ok(entries) => {
                let mut dirs: Vec<(String, PathBuf)> = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    dirs.push((name, path));
                }
                dirs.sort_by(|a, b| {
                    a.0.to_ascii_lowercase()
                        .cmp(&b.0.to_ascii_lowercase())
                        .then_with(|| a.0.cmp(&b.0))
                });
                self.all_subdirs = dirs;
            }
            Err(e) => {
                self.read_error = Some(format!("Cannot read directory: {e}"));
            }
        }
    }

    pub fn visible_entries(&self) -> Vec<DirPickerEntry> {
        let mut entries = vec![DirPickerEntry::UseCurrent];
        if self.current_dir.parent().is_some() {
            entries.push(DirPickerEntry::Parent);
        }

        let needle = self.filter.to_ascii_lowercase();
        let allow_hidden = self.show_hidden || self.filter.starts_with('.');

        for (name, path) in &self.all_subdirs {
            if !allow_hidden && name.starts_with('.') {
                continue;
            }
            if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            entries.push(DirPickerEntry::Subdir {
                name: name.clone(),
                path: path.clone(),
            });
        }
        entries
    }

    pub fn move_up(&mut self) {
        let len = self.visible_entries().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = if self.selected == 0 {
            len - 1
        } else {
            self.selected - 1
        };
    }

    pub fn move_down(&mut self) {
        let len = self.visible_entries().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected + 1) % len;
    }

    pub fn push_filter_char(&mut self, c: char) {
        self.filter.push(c);
        self.clamp_selection();
        // Auto-focus the first matching subdir if available when filtering
        let entries = self.visible_entries();
        if let Some(first_subdir) = entries
            .iter()
            .position(|e| matches!(e, DirPickerEntry::Subdir { .. }))
        {
            self.selected = first_subdir;
        }
    }

    pub fn pop_filter_char(&mut self) -> bool {
        if self.filter.pop().is_some() {
            self.clamp_selection();
            true
        } else {
            false
        }
    }

    pub fn clear_filter(&mut self) {
        self.filter.clear();
        self.clamp_selection();
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.clamp_selection();
    }

    pub fn go_parent(&mut self) -> bool {
        if let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) {
            let prev_name = self
                .current_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string);
            self.current_dir = parent;
            self.reload();
            if let Some(prev) = prev_name {
                let entries = self.visible_entries();
                if let Some(idx) = entries
                    .iter()
                    .position(|e| matches!(e, DirPickerEntry::Subdir { name, .. } if name == &prev))
                {
                    self.selected = idx;
                }
            }
            return true;
        }
        false
    }

    /// Enters the highlighted subdir (or goes to parent if `..` is selected).
    /// Returns `Some(path)` if `UseCurrent` was selected; `None` if navigation occurred.
    pub fn activate_selected(&mut self) -> Option<PathBuf> {
        let entries = self.visible_entries();
        match entries.get(self.selected)? {
            DirPickerEntry::UseCurrent => Some(self.current_dir.clone()),
            DirPickerEntry::Parent => {
                self.go_parent();
                None
            }
            DirPickerEntry::Subdir { path, .. } => {
                self.current_dir = resolve_path(path);
                self.reload();
                None
            }
        }
    }

    /// Immediately selects whichever directory is currently highlighted (or `current_dir` for UseCurrent/Parent).
    pub fn pick_highlighted(&self) -> PathBuf {
        let entries = self.visible_entries();
        match entries.get(self.selected) {
            Some(DirPickerEntry::Subdir { path, .. }) => resolve_path(path),
            _ => self.current_dir.clone(),
        }
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_entries().len();
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }
}

/// Outcome of a `Tab` directory-path autocomplete attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCompletion {
    pub completed_input: String,
    pub hint: Option<String>,
}

/// Autocompletes a partial directory path against the filesystem (for `Tab` in text input).
pub fn autocomplete_directory_input(
    store: &ProfileStore,
    active_workspace: &Path,
    raw_input: &str,
) -> Option<PathCompletion> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return None;
    }

    let trailing_sep = trimmed.ends_with('/') || trimmed.ends_with('\\');
    let expanded = if trimmed == "~" {
        store.home_dir.clone()
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        store.home_dir.join(rest)
    } else {
        let p = PathBuf::from(trimmed);
        if p.is_relative() {
            active_workspace.join(p)
        } else {
            p
        }
    };

    let (search_dir, prefix) = if trailing_sep {
        (expanded, String::new())
    } else {
        let parent = expanded.parent()?.to_path_buf();
        let file = expanded
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        (parent, file)
    };

    if !search_dir.is_dir() {
        return None;
    }

    let prefix_lower = prefix.to_ascii_lowercase();
    let allow_hidden = prefix.starts_with('.');
    let mut matches: Vec<(String, PathBuf)> = Vec::new();

    if let Ok(entries) = fs::read_dir(&search_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !allow_hidden && name.starts_with('.') {
                continue;
            }
            if name.to_ascii_lowercase().starts_with(&prefix_lower) {
                matches.push((name, path));
            }
        }
    }

    if matches.is_empty() {
        return Some(PathCompletion {
            completed_input: raw_input.to_string(),
            hint: Some("No matching directories (press Ctrl+B to browse).".to_string()),
        });
    }

    matches.sort_by_key(|a| a.0.to_ascii_lowercase());

    if matches.len() == 1 {
        let target = &matches[0].1;
        let mut display = store.format_display_path(target);
        if !display.ends_with('/') {
            display.push('/');
        }
        return Some(PathCompletion {
            completed_input: display,
            hint: None,
        });
    }

    let common =
        longest_common_prefix(&matches.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>());
    let completed_path = search_dir.join(&common);
    let completed_input = if common.len() > prefix.len() {
        store.format_display_path(&completed_path)
    } else {
        raw_input.to_string()
    };

    let preview: Vec<String> = matches
        .iter()
        .take(5)
        .map(|(n, _)| format!("{n}/"))
        .collect();
    let suffix = if matches.len() > 5 {
        format!(" (+{} more)", matches.len() - 5)
    } else {
        String::new()
    };

    Some(PathCompletion {
        completed_input,
        hint: Some(format!("Matches: {}{}", preview.join(", "), suffix)),
    })
}

fn nearest_existing_dir(path: &Path) -> Option<PathBuf> {
    let mut cur = Some(path);
    while let Some(p) = cur {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
        cur = p.parent();
    }
    None
}

fn longest_common_prefix(items: &[&str]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.chars().collect();
    for item in items.iter().skip(1) {
        let mut new_len = 0;
        for (a, b) in prefix.iter().zip(item.chars()) {
            if a.eq_ignore_ascii_case(&b) {
                new_len += 1;
            } else {
                break;
            }
        }
        prefix.truncate(new_len);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn dir_picker_navigates_filters_and_selects_subdirectories() {
        let tmp = TempDir::new().unwrap();
        let root = resolve_path(tmp.path());
        fs::create_dir_all(root.join("alpha").join("nested")).unwrap();
        fs::create_dir_all(root.join("beta")).unwrap();
        fs::create_dir_all(root.join(".hidden-dir")).unwrap();
        fs::write(root.join("regular-file.txt"), "hello").unwrap();

        let mut picker = DirPicker::open(Some(&root), &root);
        let entries = picker.visible_entries();
        // UseCurrent, Parent, alpha, beta (hidden excluded, file excluded)
        assert!(entries
            .iter()
            .any(|e| matches!(e, DirPickerEntry::UseCurrent)));
        assert!(entries
            .iter()
            .any(|e| matches!(e, DirPickerEntry::Subdir { name, .. } if name == "alpha")));
        assert!(entries
            .iter()
            .any(|e| matches!(e, DirPickerEntry::Subdir { name, .. } if name == "beta")));
        assert!(!entries
            .iter()
            .any(|e| matches!(e, DirPickerEntry::Subdir { name, .. } if name == ".hidden-dir")));

        // Filter to "alp" -> focuses "alpha"
        picker.push_filter_char('a');
        picker.push_filter_char('l');
        assert_eq!(picker.pick_highlighted(), root.join("alpha"));

        // Enter "alpha"
        assert!(picker.activate_selected().is_none());
        assert_eq!(picker.current_dir, root.join("alpha"));

        // Activate index 0 (UseCurrent) -> returns alpha
        assert_eq!(picker.activate_selected(), Some(root.join("alpha")));

        // Go back to parent -> re-focuses "alpha"
        assert!(picker.go_parent());
        assert_eq!(picker.current_dir, root);
        assert_eq!(picker.pick_highlighted(), root.join("alpha"));
    }

    #[test]
    fn autocomplete_directory_input_completes_single_and_common_prefix() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        fs::create_dir_all(home.join("IdeaProjects").join("ai-cli")).unwrap();
        fs::create_dir_all(home.join("Projects").join("app-one")).unwrap();
        fs::create_dir_all(home.join("Projects").join("app-two")).unwrap();

        let store = ProfileStore::with_home(home.clone());

        // Single match completes fully with trailing '/'
        let single = autocomplete_directory_input(&store, &home, "~/Idea").unwrap();
        assert_eq!(single.completed_input, "~/IdeaProjects/");
        assert!(single.hint.is_none());

        // Multiple matches complete common prefix and show hint
        let multi = autocomplete_directory_input(&store, &home, "~/Projects/a").unwrap();
        assert_eq!(multi.completed_input, "~/Projects/app-");
        assert!(multi.hint.as_deref().unwrap_or("").contains("app-one/"));
        assert!(multi.hint.as_deref().unwrap_or("").contains("app-two/"));
    }
}
