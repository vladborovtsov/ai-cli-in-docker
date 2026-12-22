use crate::tui::keybindings::{
    help_entries_from_bindings, keys_for_action, FooterKeyMode, GeneratedHelpRow, GlobalAction,
    BUILD_PICKER_BINDINGS, DIR_PICKER_BINDINGS, DIR_PROMPT_BINDINGS, GLOBAL_BINDINGS,
    LAUNCH_BINDINGS, MOUNTS_MODAL_BINDINGS, OPTIONS_MODAL_BINDINGS, SESSIONS_BINDINGS,
    TERMINAL_BINDINGS, TERMINAL_EXTERNAL_TIPS, TERMINAL_SWITCHER_BINDINGS, WORKSPACES_BINDINGS,
};
use crate::tui::Tab;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpModal {
    pub focused_tab: Tab,
    pub scroll: usize,
}

impl HelpModal {
    pub fn new(focused_tab: Tab) -> Self {
        Self {
            focused_tab,
            scroll: 0,
        }
    }
}

pub type HelpEntry = GeneratedHelpRow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpSection {
    pub title: &'static str,
    pub tab: Option<Tab>,
    pub entries: Vec<HelpEntry>,
}

fn build_launch_section() -> HelpSection {
    let mut entries = help_entries_from_bindings(LAUNCH_BINDINGS, None);
    let build_key = keys_for_action(GLOBAL_BINDINGS, GlobalAction::OpenBuild, FooterKeyMode::All);
    if !build_key.is_empty() {
        entries.push(HelpEntry {
            keys: build_key,
            description: "Build / rebuild Docker images (or view running build log)",
        });
    }
    HelpSection {
        title: "Tab 1 · Launch",
        tab: Some(Tab::Launch),
        entries,
    }
}

fn build_sessions_section() -> HelpSection {
    let mut entries = help_entries_from_bindings(SESSIONS_BINDINGS, None);
    let esc_key = keys_for_action(GLOBAL_BINDINGS, GlobalAction::Escape, FooterKeyMode::First);
    if !esc_key.is_empty() {
        entries.push(HelpEntry {
            keys: esc_key,
            description: "Clear active search query or project scope filter",
        });
    }
    HelpSection {
        title: "Tab 2 · AI Sessions",
        tab: Some(Tab::Sessions),
        entries,
    }
}

fn build_workspaces_section() -> HelpSection {
    HelpSection {
        title: "Tab 3 · Workspaces & Profiles",
        tab: Some(Tab::Workspaces),
        entries: help_entries_from_bindings(WORKSPACES_BINDINGS, None),
    }
}

fn build_terminal_section() -> HelpSection {
    let mut entries = help_entries_from_bindings(TERMINAL_BINDINGS, None);
    for &(keys, description) in TERMINAL_EXTERNAL_TIPS {
        entries.push(HelpEntry {
            keys: keys.to_string(),
            description,
        });
    }
    HelpSection {
        title: "Tab 4 · Embedded Terminal",
        tab: Some(Tab::Terminal),
        entries,
    }
}

fn build_global_section() -> HelpSection {
    HelpSection {
        title: "Global & Navigation",
        tab: None,
        entries: help_entries_from_bindings(GLOBAL_BINDINGS, None),
    }
}

fn build_modals_section() -> HelpSection {
    let mut entries = Vec::new();
    entries.extend(help_entries_from_bindings(
        OPTIONS_MODAL_BINDINGS,
        Some("Options"),
    ));
    entries.extend(help_entries_from_bindings(
        DIR_PROMPT_BINDINGS,
        Some("Dir Prompt"),
    ));
    entries.extend(help_entries_from_bindings(
        DIR_PICKER_BINDINGS,
        Some("Dir Browser"),
    ));
    entries.extend(help_entries_from_bindings(
        TERMINAL_SWITCHER_BINDINGS,
        Some("Switcher"),
    ));
    entries.extend(help_entries_from_bindings(
        BUILD_PICKER_BINDINGS,
        Some("Build Picker"),
    ));
    entries.extend(help_entries_from_bindings(
        MOUNTS_MODAL_BINDINGS,
        Some("Mounts"),
    ));
    HelpSection {
        title: "Modals & Quick Actions",
        tab: None,
        entries,
    }
}

/// Returns all help sections generated from the live keybinding tables, with `focused_tab`'s
/// section promoted first, followed by Global & Navigation, the remaining tabs, and Modals.
pub fn ordered_help_sections(focused_tab: Tab) -> Vec<HelpSection> {
    let tab_sections = [
        build_launch_section(),
        build_sessions_section(),
        build_workspaces_section(),
        build_terminal_section(),
    ];
    let mut ordered = Vec::with_capacity(6);
    if let Some(current) = tab_sections.iter().find(|s| s.tab == Some(focused_tab)) {
        ordered.push(current.clone());
    }
    ordered.push(build_global_section());
    for section in tab_sections {
        if section.tab != Some(focused_tab) {
            ordered.push(section);
        }
    }
    ordered.push(build_modals_section());
    ordered
}

/// Total logical lines rendered inside the scrollable Help modal body.
pub fn help_content_line_count(focused_tab: Tab) -> usize {
    let sections = ordered_help_sections(focused_tab);
    let mut total = 0usize;
    for (idx, section) in sections.iter().enumerate() {
        if idx > 0 {
            total += 1; // blank separator between sections
        }
        total += 1; // section header line
        total += section.entries.len();
    }
    total
}

/// Modal outer height (including 2 border rows and 1 pinned footer row) for a given terminal height.
pub fn help_modal_outer_height(total_lines: usize, frame_height: u16) -> u16 {
    let desired = (total_lines + 3).min(u16::MAX as usize) as u16;
    let max_h = frame_height.saturating_sub(2).max(6);
    desired.min(max_h).max(10u16.min(max_h))
}

/// Number of visible scrollable body rows inside the Help modal for a given terminal height.
pub fn help_modal_body_rows(total_lines: usize, frame_height: u16) -> usize {
    let outer = help_modal_outer_height(total_lines, frame_height);
    outer.saturating_sub(3).max(1) as usize
}

/// Maximum valid vertical scroll offset for the Help modal at `frame_height`.
pub fn help_modal_max_scroll(focused_tab: Tab, frame_height: u16) -> usize {
    let total = help_content_line_count(focused_tab);
    let body_rows = help_modal_body_rows(total, frame_height);
    total.saturating_sub(body_rows)
}

/// Packs prioritized footer hint segments into `max_width` columns without mid-segment clipping.
///
/// Order in output: `pinned_left` + fitting `optional` (in priority order) + `pinned_right`.
/// Guaranteed: `pinned_right` (e.g. `?: Help`, `q: Quit`) is always preserved if it fits in `max_width`.
pub fn fit_footer_segments<L: AsRef<str>, O: AsRef<str>, R: AsRef<str>>(
    pinned_left: &[L],
    optional: &[O],
    pinned_right: &[R],
    sep: &str,
    max_width: usize,
) -> Vec<String> {
    if max_width == 0 {
        return Vec::new();
    }
    let sep_w = sep.chars().count();

    let mut right_kept: Vec<String> = Vec::new();
    let mut right_w = 0usize;
    for seg in pinned_right {
        let s = seg.as_ref();
        let w = s.chars().count();
        let added = if right_kept.is_empty() { w } else { sep_w + w };
        if right_w + added <= max_width {
            right_kept.push(s.to_string());
            right_w += added;
        }
    }

    let mut left_kept: Vec<String> = Vec::new();
    let mut left_w = 0usize;
    for seg in pinned_left {
        let s = seg.as_ref();
        let w = s.chars().count();
        let added = if left_kept.is_empty() { w } else { sep_w + w };
        let bridge = if right_kept.is_empty() { 0 } else { sep_w };
        if left_w + added + bridge + right_w <= max_width {
            left_kept.push(s.to_string());
            left_w += added;
        }
    }

    let mut opt_kept: Vec<String> = Vec::new();
    let mut opt_w = 0usize;
    for seg in optional {
        let s = seg.as_ref();
        let w = s.chars().count();
        let has_before = !left_kept.is_empty() || !opt_kept.is_empty();
        let added = if has_before { sep_w + w } else { w };
        let bridge = if right_kept.is_empty() { 0 } else { sep_w };
        if left_w + opt_w + added + bridge + right_w <= max_width {
            opt_kept.push(s.to_string());
            opt_w += added;
        }
    }

    let mut result = Vec::with_capacity(left_kept.len() + opt_kept.len() + right_kept.len());
    result.extend(left_kept);
    result.extend(opt_kept);
    result.extend(right_kept);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordered_help_sections_promotes_active_tab_first_and_keeps_all_six() {
        for tab in [Tab::Launch, Tab::Sessions, Tab::Workspaces, Tab::Terminal] {
            let sections = ordered_help_sections(tab);
            assert_eq!(sections.len(), 6);
            assert_eq!(sections[0].tab, Some(tab));
            assert_eq!(sections[1].title, "Global & Navigation");
            assert_eq!(sections[5].title, "Modals & Quick Actions");
            for s in &sections {
                assert!(
                    !s.entries.is_empty(),
                    "section {} should not be empty",
                    s.title
                );
                for e in &s.entries {
                    assert!(!e.keys.trim().is_empty());
                    assert!(!e.description.trim().is_empty());
                }
            }
        }
    }

    #[test]
    fn help_content_line_count_matches_sections_plus_separators() {
        let count = help_content_line_count(Tab::Launch);
        let sections = ordered_help_sections(Tab::Launch);
        let expected: usize = sections.iter().map(|s| 1 + s.entries.len()).sum::<usize>()
            + sections.len().saturating_sub(1);
        assert_eq!(count, expected);
        assert!(count > 40);
    }

    #[test]
    fn fit_footer_segments_preserves_help_and_quit_without_overflowing() {
        let optional = [
            "Enter: Run",
            "w: Folder",
            "p: Profile",
            "b: Build",
            "o: Options",
            "c: Mode",
            "s: SSH",
            "h: Hooks",
            "Tab/1-4: Tabs",
            "r: Refresh",
            "F9: Select",
        ];
        let pinned_right = ["?: Help", "q: Quit"];

        for width in [40usize, 68, 80, 100, 140] {
            let segs =
                fit_footer_segments::<&str, _, _>(&[], &optional, &pinned_right, " | ", width);
            let joined = segs.join(" | ");
            assert!(
                joined.chars().count() <= width,
                "width={width}, got {} chars: {joined}",
                joined.chars().count()
            );
            assert!(
                joined.contains("?: Help"),
                "width={width} missing ?: Help in: {joined}"
            );
            assert!(
                joined.contains("q: Quit"),
                "width={width} missing q: Quit in: {joined}"
            );
        }

        // At wide width (160 cols), all optional hints should fit
        let wide = fit_footer_segments::<&str, _, _>(&[], &optional, &pinned_right, " | ", 160)
            .join(" | ");
        assert!(wide.contains("F9: Select"));
        assert!(wide.contains("o: Options"));
    }

    #[test]
    fn fit_footer_segments_keeps_pinned_left_and_right_when_space_allows() {
        let segs = fit_footer_segments(
            &["[SEL MODE]"],
            &["Enter: Run", "w: Folder", "o: Options"],
            &["?: Help", "q: Quit"],
            " | ",
            45,
        );
        let joined = segs.join(" | ");
        assert!(joined.chars().count() <= 45);
        assert!(joined.starts_with("[SEL MODE]"));
        assert!(joined.ends_with("?: Help | q: Quit"));
    }
}
