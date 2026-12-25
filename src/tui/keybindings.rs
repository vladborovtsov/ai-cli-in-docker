use crate::tui::Tab;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Declarative matcher for a single keystroke or key range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMatcher {
    /// Matches `KeyCode` when neither `CONTROL` nor `ALT` is pressed.
    /// (`SHIFT` is allowed so uppercase chars and shifted symbols like `'A'`, `'H'`, `'?'` match naturally.)
    Plain(KeyCode),
    /// Matches `KeyCode` regardless of modifiers (used for function keys whose modifier flags vary across terminals).
    AnyMod(KeyCode),
    /// Matches `KeyCode` with `CONTROL` pressed and `ALT` NOT pressed.
    Ctrl(KeyCode),
    /// Matches `KeyCode` with exact `KeyModifiers::CONTROL` (no `SHIFT`, no `ALT`).
    /// Used for `Ctrl+V` so `Ctrl+Shift+V` terminal paste is never hijacked.
    CtrlExact(KeyCode),
    /// Matches `KeyCode` with `ALT` pressed and `CONTROL` NOT pressed.
    Alt(KeyCode),
    /// Matches `KeyCode` with `SHIFT` pressed and neither `CONTROL` nor `ALT` pressed.
    Shift(KeyCode),
    /// Matches `KeyCode` with both `CONTROL` and `ALT` pressed.
    CtrlAlt(KeyCode),
    /// Matches any plain ASCII digit character in `start..=end` (no `CONTROL`, no `ALT`).
    DigitRange(char, char),
}

impl KeyMatcher {
    pub fn matches(&self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match *self {
            Self::Plain(code) => key.code == code && !ctrl && !alt,
            Self::AnyMod(code) => key.code == code,
            Self::Ctrl(code) => key.code == code && ctrl && !alt,
            Self::CtrlExact(code) => key.code == code && key.modifiers == KeyModifiers::CONTROL,
            Self::Alt(code) => key.code == code && alt && !ctrl,
            Self::Shift(code) => key.code == code && shift && !ctrl && !alt,
            Self::CtrlAlt(code) => key.code == code && ctrl && alt,
            Self::DigitRange(start, end) => {
                !ctrl && !alt && matches!(key.code, KeyCode::Char(c) if c >= start && c <= end)
            }
        }
    }

    #[cfg(test)]
    pub fn sample_events(&self) -> Vec<KeyEvent> {
        match *self {
            Self::Plain(code) => vec![KeyEvent::new(code, KeyModifiers::NONE)],
            Self::AnyMod(code) => vec![KeyEvent::new(code, KeyModifiers::NONE)],
            Self::Ctrl(code) => vec![KeyEvent::new(code, KeyModifiers::CONTROL)],
            Self::CtrlExact(code) => vec![KeyEvent::new(code, KeyModifiers::CONTROL)],
            Self::Alt(code) => vec![KeyEvent::new(code, KeyModifiers::ALT)],
            Self::Shift(code) => vec![KeyEvent::new(code, KeyModifiers::SHIFT)],
            Self::CtrlAlt(code) => {
                vec![KeyEvent::new(
                    code,
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                )]
            }
            Self::DigitRange(start, end) => (start..=end)
                .map(|c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .collect(),
        }
    }
}

/// One key combination paired with its optional display label.
///
/// `label: None` marks invisible terminal-compatibility or case aliases
/// (e.g., `Ctrl+4` for `Ctrl+\`, `Ctrl+7` for `Ctrl+_`, uppercase `'Q'` alongside `'q'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpec {
    pub matcher: KeyMatcher,
    pub label: Option<&'static str>,
    /// Secondary aliases (like vim `j`/`k`) render after primary keys (`↑`/`↓`) when grouped.
    pub secondary: bool,
}

impl KeySpec {
    pub const fn plain(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::Plain(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn plain_secondary(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::Plain(code),
            label: Some(label),
            secondary: true,
        }
    }

    pub const fn plain_alias(code: KeyCode) -> Self {
        Self {
            matcher: KeyMatcher::Plain(code),
            label: None,
            secondary: true,
        }
    }

    pub const fn any_mod(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::AnyMod(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn ctrl(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::Ctrl(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn ctrl_secondary(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::Ctrl(code),
            label: Some(label),
            secondary: true,
        }
    }

    pub const fn ctrl_alias(code: KeyCode) -> Self {
        Self {
            matcher: KeyMatcher::Ctrl(code),
            label: None,
            secondary: true,
        }
    }

    pub const fn ctrl_exact(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::CtrlExact(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn ctrl_exact_alias(code: KeyCode) -> Self {
        Self {
            matcher: KeyMatcher::CtrlExact(code),
            label: None,
            secondary: true,
        }
    }

    pub const fn alt(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::Alt(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn shift(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::Shift(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn ctrl_alt(code: KeyCode, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::CtrlAlt(code),
            label: Some(label),
            secondary: false,
        }
    }

    pub const fn ctrl_alt_alias(code: KeyCode) -> Self {
        Self {
            matcher: KeyMatcher::CtrlAlt(code),
            label: None,
            secondary: true,
        }
    }

    pub const fn digit_range(start: char, end: char, label: &'static str) -> Self {
        Self {
            matcher: KeyMatcher::DigitRange(start, end),
            label: Some(label),
            secondary: false,
        }
    }
}

/// How a `KeyBinding` projects into the Help modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpDoc {
    /// Emit as its own row with keys auto-formatted from `KeySpec`s.
    Row { description: &'static str },
    /// Start a grouped row combining visible `KeySpec`s from all bindings with the same `id`.
    Group {
        id: &'static str,
        description: &'static str,
    },
    /// Contribute visible `KeySpec`s to an earlier `Group(id)` row in the same table.
    GroupMember(&'static str),
    /// Omit from this table's Help rows (e.g., already surfaced via another scope).
    Hidden,
}

/// How many visible `KeySpec` labels from a binding to include in a compact footer hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FooterKeyMode {
    First,
    All,
}

/// Optional compact footer hint metadata attached to a `KeyBinding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FooterHintSpec {
    pub verb: &'static str,
    pub key_mode: FooterKeyMode,
    /// Combines multiple bindings sharing `group_id` into one footer chip (e.g. `a/x: Live`, `F10/F11: Prev/Next`).
    pub group_id: Option<&'static str>,
    pub pinned_right: bool,
}

impl FooterHintSpec {
    pub const fn optional(verb: &'static str, key_mode: FooterKeyMode) -> Self {
        Self {
            verb,
            key_mode,
            group_id: None,
            pinned_right: false,
        }
    }

    pub const fn optional_group(
        group_id: &'static str,
        verb: &'static str,
        key_mode: FooterKeyMode,
    ) -> Self {
        Self {
            verb,
            key_mode,
            group_id: Some(group_id),
            pinned_right: false,
        }
    }

    pub const fn pinned_right(verb: &'static str, key_mode: FooterKeyMode) -> Self {
        Self {
            verb,
            key_mode,
            group_id: None,
            pinned_right: true,
        }
    }
}

/// Single-source-of-truth keybinding definition used by input dispatch, Help modal, and footers.
#[derive(Debug, Clone, Copy)]
pub struct KeyBinding<A: Copy + 'static> {
    pub action: A,
    pub keys: &'static [KeySpec],
    pub help: HelpDoc,
    pub footer: Option<FooterHintSpec>,
}

/// A rendered key/description row for the Help modal (generated from `KeyBinding` tables).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedHelpRow {
    pub keys: String,
    pub description: &'static str,
}

// ---------------------------------------------------------------------------
// Shared cross-scope key slices (one definition reused across Global/Tab4/Modals)
// ---------------------------------------------------------------------------

/// `F9` or `Ctrl+_` (plus Unix non-CSI-u raw `0x1f` aliases `Ctrl+-` / `Ctrl+7`).
pub const MOUSE_TOGGLE_KEYS: &[KeySpec] = &[
    KeySpec::any_mod(KeyCode::F(9), "F9"),
    KeySpec::ctrl(KeyCode::Char('_'), "Ctrl+_"),
    KeySpec::ctrl_alias(KeyCode::Char('-')),
    KeySpec::ctrl_alias(KeyCode::Char('7')),
];

/// `F12` or `Ctrl+\` (plus Unix non-CSI-u raw `0x1c` alias `Ctrl+4`).
pub const TERMINAL_TOGGLE_KEYS: &[KeySpec] = &[
    KeySpec::any_mod(KeyCode::F(12), "F12"),
    KeySpec::ctrl(KeyCode::Char('\\'), "Ctrl+\\"),
    KeySpec::ctrl_alias(KeyCode::Char('4')),
];

/// `F8` or `Ctrl+Q` (lowercase + uppercase).
pub const TERMINAL_SWITCHER_KEYS: &[KeySpec] = &[
    KeySpec::any_mod(KeyCode::F(8), "F8"),
    KeySpec::ctrl(KeyCode::Char('q'), "Ctrl+Q"),
    KeySpec::ctrl_alias(KeyCode::Char('Q')),
];

/// `F10`, `Ctrl+2`, `Alt+←`, `Ctrl+PgUp` (plus Unix `0x00` aliases `Ctrl+@` / `Ctrl+Space` / `Ctrl+Null`).
pub const TERMINAL_PREV_KEYS: &[KeySpec] = &[
    KeySpec::any_mod(KeyCode::F(10), "F10"),
    KeySpec::ctrl(KeyCode::Char('2'), "Ctrl+2"),
    KeySpec::alt(KeyCode::Left, "Alt+←"),
    KeySpec::ctrl_secondary(KeyCode::PageUp, "Ctrl+PgUp"),
    KeySpec::ctrl_alias(KeyCode::Char('@')),
    KeySpec::ctrl_alias(KeyCode::Char(' ')),
    KeySpec::ctrl_alias(KeyCode::Null),
];

/// `F11`, `Ctrl+6`, `Alt+→`, `Ctrl+PgDn` (plus `Ctrl+^` alias).
pub const TERMINAL_NEXT_KEYS: &[KeySpec] = &[
    KeySpec::any_mod(KeyCode::F(11), "F11"),
    KeySpec::ctrl(KeyCode::Char('6'), "Ctrl+6"),
    KeySpec::alt(KeyCode::Right, "Alt+→"),
    KeySpec::ctrl_secondary(KeyCode::PageDown, "Ctrl+PgDn"),
    KeySpec::ctrl_alias(KeyCode::Char('^')),
];

/// `?` or `F1` to open Help on Manager tabs and inside the Terminal Switcher.
pub const HELP_OPEN_KEYS: &[KeySpec] = &[
    KeySpec::plain(KeyCode::Char('?'), "?"),
    KeySpec::any_mod(KeyCode::F(1), "F1"),
];

/// Direct `F1` key (also triggers Help inside active Tab 4 without hijacking bare `?`).
pub const HELP_F1_KEYS: &[KeySpec] = &[KeySpec::any_mod(KeyCode::F(1), "F1")];

/// `Ctrl+C` quit signal outside active Tab 4.
pub const CTRL_C_KEYS: &[KeySpec] = &[
    KeySpec::ctrl(KeyCode::Char('c'), "Ctrl+C"),
    KeySpec::ctrl_alias(KeyCode::Char('C')),
];

// ---------------------------------------------------------------------------
// Global & Manager Navigation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalAction {
    SwitchTab(Tab),
    NextTab,
    PrevTab,
    OpenHelp,
    OpenOptions,
    OpenBuild,
    ForceRefresh,
    ToggleTerminal,
    OpenTerminalSwitcher,
    ToggleMouseCapture,
    Escape,
    Quit,
    ForceQuit,
}

pub const GLOBAL_BINDINGS: &[KeyBinding<GlobalAction>] = &[
    KeyBinding {
        action: GlobalAction::SwitchTab(Tab::Launch),
        keys: &[KeySpec::plain(KeyCode::Char('1'), "1")],
        help: HelpDoc::Group {
            id: "tabs",
            description: "Switch between Launch, AI Sessions, Workspaces, Terminal",
        },
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::SwitchTab(Tab::Sessions),
        keys: &[KeySpec::plain(KeyCode::Char('2'), "2")],
        help: HelpDoc::GroupMember("tabs"),
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::SwitchTab(Tab::Workspaces),
        keys: &[KeySpec::plain(KeyCode::Char('3'), "3")],
        help: HelpDoc::GroupMember("tabs"),
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::SwitchTab(Tab::Terminal),
        keys: &[KeySpec::plain(KeyCode::Char('4'), "4")],
        help: HelpDoc::GroupMember("tabs"),
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::NextTab,
        keys: &[KeySpec::plain(KeyCode::Tab, "Tab")],
        help: HelpDoc::GroupMember("tabs"),
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::PrevTab,
        keys: &[KeySpec::plain(KeyCode::BackTab, "Shift+Tab")],
        help: HelpDoc::GroupMember("tabs"),
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::OpenHelp,
        keys: HELP_OPEN_KEYS,
        help: HelpDoc::Row {
            description: "Open / close Keyboard Shortcuts Help",
        },
        footer: Some(FooterHintSpec::pinned_right("Help", FooterKeyMode::First)),
    },
    KeyBinding {
        action: GlobalAction::OpenOptions,
        keys: &[
            KeySpec::plain(KeyCode::Char('o'), "o"),
            KeySpec::plain_alias(KeyCode::Char('O')),
        ],
        help: HelpDoc::Row {
            description: "Open Options modal (quit policy, sync rate, notifications)",
        },
        footer: Some(FooterHintSpec::optional("Options", FooterKeyMode::First)),
    },
    KeyBinding {
        action: GlobalAction::OpenBuild,
        keys: &[KeySpec::plain(KeyCode::Char('b'), "b")],
        help: HelpDoc::Row {
            description: "Open Docker Build picker or live background build log",
        },
        footer: Some(FooterHintSpec::optional("Build", FooterKeyMode::First)),
    },
    KeyBinding {
        action: GlobalAction::ForceRefresh,
        keys: &[KeySpec::plain(KeyCode::Char('r'), "r")],
        help: HelpDoc::Row {
            description: "Force immediate refresh of containers, images, and sessions",
        },
        footer: Some(FooterHintSpec::optional("Refresh", FooterKeyMode::First)),
    },
    KeyBinding {
        action: GlobalAction::ToggleTerminal,
        keys: TERMINAL_TOGGLE_KEYS,
        help: HelpDoc::Row {
            description: "Jump to open Embedded Terminal (Tab 4) / back to Manager",
        },
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::OpenTerminalSwitcher,
        keys: TERMINAL_SWITCHER_KEYS,
        help: HelpDoc::Row {
            description: "Open Terminal Quick-Switch modal when terminals are open",
        },
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::ToggleMouseCapture,
        keys: MOUSE_TOGGLE_KEYS,
        help: HelpDoc::Row {
            description: "Toggle mouse capture / native terminal text selection",
        },
        footer: Some(FooterHintSpec::optional("Select", FooterKeyMode::First)),
    },
    KeyBinding {
        action: GlobalAction::Escape,
        keys: &[KeySpec::plain(KeyCode::Esc, "Esc")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: GlobalAction::Quit,
        keys: &[
            KeySpec::plain(KeyCode::Char('q'), "q"),
            KeySpec::plain_alias(KeyCode::Char('Q')),
        ],
        help: HelpDoc::Group {
            id: "quit",
            description: "Quit (applies configured On-Quit suspend/stop policy)",
        },
        footer: Some(FooterHintSpec::pinned_right("Quit", FooterKeyMode::First)),
    },
    KeyBinding {
        action: GlobalAction::ForceQuit,
        keys: CTRL_C_KEYS,
        help: HelpDoc::GroupMember("quit"),
        footer: None,
    },
];

// ---------------------------------------------------------------------------
// Tab 1 · Launch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchKeyAction {
    MoveUp,
    MoveDown,
    Run,
    ToggleSessionMode,
    SelectWorkspace,
    ManageMounts,
    SelectProfile,
    ToggleSsh,
    ToggleHooks,
}

pub const LAUNCH_BINDINGS: &[KeyBinding<LaunchKeyAction>] = &[
    KeyBinding {
        action: LaunchKeyAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Group {
            id: "nav",
            description: "Select tool or setup action",
        },
        footer: None,
    },
    KeyBinding {
        action: LaunchKeyAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::GroupMember("nav"),
        footer: None,
    },
    KeyBinding {
        action: LaunchKeyAction::Run,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Row {
            description: "Launch selected AI CLI or run action",
        },
        footer: Some(FooterHintSpec::optional("Run", FooterKeyMode::First)),
    },
    KeyBinding {
        action: LaunchKeyAction::ToggleSessionMode,
        keys: &[
            KeySpec::plain(KeyCode::Char('c'), "c"),
            KeySpec::plain_alias(KeyCode::Char('C')),
            KeySpec::plain_secondary(KeyCode::Left, "←"),
            KeySpec::plain_secondary(KeyCode::Right, "→"),
        ],
        help: HelpDoc::Row {
            description: "Toggle Session mode (New vs Continue Most Recent)",
        },
        footer: Some(FooterHintSpec::optional("Mode", FooterKeyMode::First)),
    },
    KeyBinding {
        action: LaunchKeyAction::SelectWorkspace,
        keys: &[KeySpec::plain(KeyCode::Char('w'), "w")],
        help: HelpDoc::Row {
            description: "Open / create workspace folder (Tab autocomplete, Ctrl+B browse)",
        },
        footer: Some(FooterHintSpec::optional("Folder", FooterKeyMode::First)),
    },
    KeyBinding {
        action: LaunchKeyAction::ManageMounts,
        keys: &[KeySpec::plain(KeyCode::Char('m'), "m")],
        help: HelpDoc::Row {
            description: "Manage extra mounted directories for active workspace",
        },
        footer: Some(FooterHintSpec::optional("Mounts", FooterKeyMode::First)),
    },
    KeyBinding {
        action: LaunchKeyAction::SelectProfile,
        keys: &[KeySpec::plain(KeyCode::Char('p'), "p")],
        help: HelpDoc::Row {
            description: "Switch or create active profile",
        },
        footer: Some(FooterHintSpec::optional("Profile", FooterKeyMode::First)),
    },
    KeyBinding {
        action: LaunchKeyAction::ToggleSsh,
        keys: &[KeySpec::plain(KeyCode::Char('s'), "s")],
        help: HelpDoc::Row {
            description: "Toggle host SSH agent forwarding for active workspace",
        },
        footer: Some(FooterHintSpec::optional("SSH", FooterKeyMode::First)),
    },
    KeyBinding {
        action: LaunchKeyAction::ToggleHooks,
        keys: &[KeySpec::plain(KeyCode::Char('h'), "h")],
        help: HelpDoc::Row {
            description: "Install / uninstall AI tracking hooks for active profile",
        },
        footer: Some(FooterHintSpec::optional("Hooks", FooterKeyMode::First)),
    },
];

// ---------------------------------------------------------------------------
// Tab 2 · AI Sessions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionsKeyAction {
    MoveUp,
    MoveDown,
    OpenOrToggle,
    ResumeAuto,
    ResumeDangerous,
    AttachLive,
    StopLive,
    ResumeInDir,
    StartSearch,
    ToggleProjectScope,
    CycleGrouping,
    CollapseOrParent,
    ExpandGroup,
    ToggleGroup,
    FoldAll,
    CycleStatusFilter,
    CycleToolFilter,
    ManageMounts,
    ToggleHooks,
}

pub const SESSIONS_BINDINGS: &[KeyBinding<SessionsKeyAction>] = &[
    KeyBinding {
        action: SessionsKeyAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Group {
            id: "nav",
            description: "Select session or group header",
        },
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::GroupMember("nav"),
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::OpenOrToggle,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Row {
            description: "Attach to live container, resume session, or toggle group",
        },
        footer: Some(FooterHintSpec::optional("Open", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::ResumeAuto,
        keys: &[KeySpec::plain(KeyCode::Char('A'), "A")],
        help: HelpDoc::Group {
            id: "claude_modes",
            description: "Resume Claude session in Auto Mode / Dangerous Mode",
        },
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::ResumeDangerous,
        keys: &[KeySpec::plain(KeyCode::Char('D'), "D")],
        help: HelpDoc::GroupMember("claude_modes"),
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::AttachLive,
        keys: &[KeySpec::plain(KeyCode::Char('a'), "a")],
        help: HelpDoc::Group {
            id: "live",
            description: "Attach to live container / stop running container",
        },
        footer: Some(FooterHintSpec::optional_group(
            "live",
            "Live",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: SessionsKeyAction::StopLive,
        keys: &[KeySpec::plain(KeyCode::Char('x'), "x")],
        help: HelpDoc::GroupMember("live"),
        footer: Some(FooterHintSpec::optional_group(
            "live",
            "Live",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: SessionsKeyAction::ResumeInDir,
        keys: &[KeySpec::plain(KeyCode::Char('w'), "w")],
        help: HelpDoc::Row {
            description: "Resume selected session in another host directory",
        },
        footer: Some(FooterHintSpec::optional("Dir", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::StartSearch,
        keys: &[KeySpec::plain(KeyCode::Char('/'), "/")],
        help: HelpDoc::Row {
            description: "Live incremental multi-word search (Enter lock, Esc clear)",
        },
        footer: Some(FooterHintSpec::optional("Search", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::ToggleProjectScope,
        keys: &[KeySpec::plain(KeyCode::Char('p'), "p")],
        help: HelpDoc::Row {
            description: "Scope sessions to selected project (or clear project scope)",
        },
        footer: Some(FooterHintSpec::optional("Scope", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::CycleGrouping,
        keys: &[KeySpec::plain(KeyCode::Char('g'), "g")],
        help: HelpDoc::Row {
            description: "Cycle grouping (Workspace / Profile / Tool / Flat)",
        },
        footer: Some(FooterHintSpec::optional("Group", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::CollapseOrParent,
        keys: &[KeySpec::plain(KeyCode::Left, "←")],
        help: HelpDoc::Group {
            id: "fold",
            description: "Collapse/expand group, jump to header, or fold/unfold all",
        },
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::ExpandGroup,
        keys: &[KeySpec::plain(KeyCode::Right, "→")],
        help: HelpDoc::GroupMember("fold"),
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::ToggleGroup,
        keys: &[KeySpec::plain(KeyCode::Char(' '), "Space")],
        help: HelpDoc::GroupMember("fold"),
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::FoldAll,
        keys: &[KeySpec::plain(KeyCode::Char('z'), "z")],
        help: HelpDoc::GroupMember("fold"),
        footer: None,
    },
    KeyBinding {
        action: SessionsKeyAction::CycleStatusFilter,
        keys: &[KeySpec::plain(KeyCode::Char('f'), "f")],
        help: HelpDoc::Group {
            id: "filters",
            description: "Cycle status filter (All / Live / Workspace) / tool filter",
        },
        footer: Some(FooterHintSpec::optional("Filter", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::CycleToolFilter,
        keys: &[KeySpec::plain(KeyCode::Char('t'), "t")],
        help: HelpDoc::GroupMember("filters"),
        footer: Some(FooterHintSpec::optional("Tool", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::ManageMounts,
        keys: &[KeySpec::plain(KeyCode::Char('m'), "m")],
        help: HelpDoc::Row {
            description: "Manage extra mounted directories for selected session (restarts if live)",
        },
        footer: Some(FooterHintSpec::optional("Mounts", FooterKeyMode::First)),
    },
    KeyBinding {
        action: SessionsKeyAction::ToggleHooks,
        keys: &[KeySpec::plain(KeyCode::Char('h'), "h")],
        help: HelpDoc::Row {
            description: "Toggle AI tracking hooks for highlighted session's profile",
        },
        footer: None,
    },
];

// ---------------------------------------------------------------------------
// Tab 3 · Workspaces & Profiles
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacesKeyAction {
    MoveUp,
    MoveDown,
    LeftOrCollapse,
    RightOrExpand,
    FocusRecents,
    FocusProfiles,
    SpaceToggleOrSwitch,
    Activate,
    ViewProjectSessions,
    StartSearch,
    CycleGrouping,
    FoldAll,
    ManageMounts,
    NewProfile,
    ToggleHooks,
}

pub const WORKSPACES_BINDINGS: &[KeyBinding<WorkspacesKeyAction>] = &[
    KeyBinding {
        action: WorkspacesKeyAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Group {
            id: "nav",
            description: "Navigate recent projects or profiles",
        },
        footer: None,
    },
    KeyBinding {
        action: WorkspacesKeyAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::GroupMember("nav"),
        footer: None,
    },
    KeyBinding {
        action: WorkspacesKeyAction::LeftOrCollapse,
        keys: &[KeySpec::plain(KeyCode::Left, "←")],
        help: HelpDoc::Group {
            id: "panes",
            description: "Switch between Recent Projects and Profiles panes (or fold)",
        },
        footer: Some(FooterHintSpec::optional_group(
            "panes",
            "Pane/Fold",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: WorkspacesKeyAction::RightOrExpand,
        keys: &[KeySpec::plain(KeyCode::Right, "→")],
        help: HelpDoc::GroupMember("panes"),
        footer: Some(FooterHintSpec::optional_group(
            "panes",
            "Pane/Fold",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: WorkspacesKeyAction::FocusRecents,
        keys: &[KeySpec::plain_secondary(KeyCode::Char('h'), "h")],
        help: HelpDoc::GroupMember("panes"),
        footer: None,
    },
    KeyBinding {
        action: WorkspacesKeyAction::FocusProfiles,
        keys: &[KeySpec::plain_secondary(KeyCode::Char('l'), "l")],
        help: HelpDoc::GroupMember("panes"),
        footer: None,
    },
    KeyBinding {
        action: WorkspacesKeyAction::SpaceToggleOrSwitch,
        keys: &[KeySpec::plain(KeyCode::Char(' '), "Space")],
        help: HelpDoc::Row {
            description: "Toggle group collapse or switch pane",
        },
        footer: None,
    },
    KeyBinding {
        action: WorkspacesKeyAction::Activate,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Row {
            description: "Activate highlighted workspace or profile (or toggle group)",
        },
        footer: Some(FooterHintSpec::optional("Activate", FooterKeyMode::First)),
    },
    KeyBinding {
        action: WorkspacesKeyAction::ViewProjectSessions,
        keys: &[KeySpec::plain(KeyCode::Char('s'), "s")],
        help: HelpDoc::Row {
            description: "Open Tab 2 (AI Sessions) pre-scoped to highlighted project",
        },
        footer: Some(FooterHintSpec::optional("Sessions", FooterKeyMode::First)),
    },
    KeyBinding {
        action: WorkspacesKeyAction::StartSearch,
        keys: &[KeySpec::plain(KeyCode::Char('/'), "/")],
        help: HelpDoc::Row {
            description: "Live search recent projects (Enter lock, Esc clear)",
        },
        footer: Some(FooterHintSpec::optional("Search", FooterKeyMode::First)),
    },
    KeyBinding {
        action: WorkspacesKeyAction::CycleGrouping,
        keys: &[KeySpec::plain(KeyCode::Char('g'), "g")],
        help: HelpDoc::Group {
            id: "group",
            description: "Cycle grouping (Profile / Parent Dir / Flat) / fold all",
        },
        footer: Some(FooterHintSpec::optional("Group", FooterKeyMode::First)),
    },
    KeyBinding {
        action: WorkspacesKeyAction::FoldAll,
        keys: &[KeySpec::plain(KeyCode::Char('z'), "z")],
        help: HelpDoc::GroupMember("group"),
        footer: None,
    },
    KeyBinding {
        action: WorkspacesKeyAction::ManageMounts,
        keys: &[KeySpec::plain(KeyCode::Char('m'), "m")],
        help: HelpDoc::Row {
            description: "Manage extra mounted directories for highlighted project",
        },
        footer: Some(FooterHintSpec::optional("Mounts", FooterKeyMode::First)),
    },
    KeyBinding {
        action: WorkspacesKeyAction::NewProfile,
        keys: &[KeySpec::plain(KeyCode::Char('n'), "n")],
        help: HelpDoc::Row {
            description: "Create and activate a new profile",
        },
        footer: Some(FooterHintSpec::optional(
            "New Profile",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: WorkspacesKeyAction::ToggleHooks,
        keys: &[KeySpec::plain(KeyCode::Char('H'), "H")],
        help: HelpDoc::Row {
            description: "Toggle AI tracking hooks for highlighted profile",
        },
        footer: Some(FooterHintSpec::optional("Hooks", FooterKeyMode::First)),
    },
];

// ---------------------------------------------------------------------------
// Tab 4 · Embedded Terminal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKeyAction {
    ToggleManager,
    OpenHelp,
    OpenSwitcher,
    PrevTab,
    NextTab,
    CloseTab,
    ToggleMouseCapture,
    ScrollUpHalfPage,
    ScrollDownHalfPage,
    PasteClipboardImageExplicit,
    PasteClipboardImageAuto,
}

pub const TERMINAL_BINDINGS: &[KeyBinding<TerminalKeyAction>] = &[
    KeyBinding {
        action: TerminalKeyAction::ToggleManager,
        keys: TERMINAL_TOGGLE_KEYS,
        help: HelpDoc::Row {
            description: "Flip between Terminal (Tab 4) and Manager tabs (1–3)",
        },
        footer: None, // rendered as the leading green Manager pill
    },
    KeyBinding {
        action: TerminalKeyAction::OpenHelp,
        keys: HELP_F1_KEYS,
        help: HelpDoc::Row {
            description: "Open / close this Keyboard Shortcuts Help modal",
        },
        footer: Some(FooterHintSpec::pinned_right("Help", FooterKeyMode::First)),
    },
    KeyBinding {
        action: TerminalKeyAction::OpenSwitcher,
        keys: TERMINAL_SWITCHER_KEYS,
        help: HelpDoc::Row {
            description: "Open Terminal Quick-Switch modal (1–9 jump, s SSH, m Mounts, ? Help)",
        },
        footer: Some(FooterHintSpec::optional("Switch", FooterKeyMode::All)),
    },
    KeyBinding {
        action: TerminalKeyAction::PrevTab,
        keys: TERMINAL_PREV_KEYS,
        help: HelpDoc::Row {
            description: "Previous terminal tab",
        },
        footer: Some(FooterHintSpec::optional_group(
            "cycle",
            "Prev/Next",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalKeyAction::NextTab,
        keys: TERMINAL_NEXT_KEYS,
        help: HelpDoc::Row {
            description: "Next terminal tab",
        },
        footer: Some(FooterHintSpec::optional_group(
            "cycle",
            "Prev/Next",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalKeyAction::CloseTab,
        keys: &[
            KeySpec::ctrl_alt(KeyCode::Char('w'), "Ctrl+Alt+W"),
            KeySpec::ctrl_alt_alias(KeyCode::Char('W')),
        ],
        help: HelpDoc::Row {
            description: "Detach and close active terminal tab (container keeps running)",
        },
        footer: Some(FooterHintSpec::optional("Close", FooterKeyMode::First)),
    },
    KeyBinding {
        action: TerminalKeyAction::ToggleMouseCapture,
        keys: MOUSE_TOGGLE_KEYS,
        help: HelpDoc::Row {
            description: "Toggle mouse capture / [SEL MODE] for native text selection",
        },
        footer: Some(FooterHintSpec::optional("Select", FooterKeyMode::First)),
    },
    KeyBinding {
        action: TerminalKeyAction::ScrollUpHalfPage,
        keys: &[KeySpec::shift(KeyCode::PageUp, "Shift+PgUp")],
        help: HelpDoc::Group {
            id: "scrollback",
            description: "Scroll host scrollback buffer (when mouse protocol is off)",
        },
        footer: None,
    },
    KeyBinding {
        action: TerminalKeyAction::ScrollDownHalfPage,
        keys: &[KeySpec::shift(KeyCode::PageDown, "Shift+PgDn")],
        help: HelpDoc::GroupMember("scrollback"),
        footer: None,
    },
    KeyBinding {
        action: TerminalKeyAction::PasteClipboardImageAuto,
        keys: &[
            KeySpec::ctrl_exact(KeyCode::Char('v'), "Ctrl+V"),
            KeySpec::ctrl_exact_alias(KeyCode::Char('V')),
        ],
        help: HelpDoc::Group {
            id: "img_paste",
            description: "Paste clipboard screenshot into /tmp/ai-docker-paste/",
        },
        footer: Some(FooterHintSpec::optional_group(
            "img_paste",
            "Img",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalKeyAction::PasteClipboardImageExplicit,
        keys: &[
            KeySpec::any_mod(KeyCode::F(7), "F7"),
            KeySpec::ctrl_alt(KeyCode::Char('v'), "Ctrl+Alt+V"),
            KeySpec::ctrl_alt_alias(KeyCode::Char('V')),
        ],
        help: HelpDoc::GroupMember("img_paste"),
        footer: Some(FooterHintSpec::optional_group(
            "img_paste",
            "Img",
            FooterKeyMode::First,
        )),
    },
];

/// Non-KeyEvent Tab 4 interactions (host paste event & container tmux prefix) shown in Help.
pub const TERMINAL_EXTERNAL_TIPS: &[(&str, &str)] = &[
    (
        "Drag / Select",
        "Auto-copies selection to host clipboard (OSC 52 + shell fallback)",
    ),
    (
        "Drag & Drop / Paste",
        "Rewrite workspace paths or copy host files into container",
    ),
    (
        "Ctrl+B d",
        "Detach inside tmux (exited tab: Enter/Esc close, r re-attach)",
    ),
];

// ---------------------------------------------------------------------------
// Modal Quick-Action Binding Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpModalAction {
    Close,
    ScrollUp,
    ScrollDown,
    PageUp,
    PageDown,
    JumpTop,
    JumpBottom,
}

pub const HELP_MODAL_BINDINGS: &[KeyBinding<HelpModalAction>] = &[
    KeyBinding {
        action: HelpModalAction::ScrollUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "scroll",
            "Scroll",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: HelpModalAction::ScrollDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "scroll",
            "Scroll",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: HelpModalAction::PageUp,
        keys: &[
            KeySpec::plain(KeyCode::PageUp, "PgUp"),
            KeySpec::plain_secondary(KeyCode::Char('b'), "b"),
            KeySpec::ctrl_secondary(KeyCode::Char('u'), "Ctrl+U"),
            KeySpec::ctrl_alias(KeyCode::Char('U')),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "page",
            "Page",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: HelpModalAction::PageDown,
        keys: &[
            KeySpec::plain(KeyCode::PageDown, "PgDn"),
            KeySpec::plain_secondary(KeyCode::Char(' '), "Space"),
            KeySpec::plain_secondary(KeyCode::Char('f'), "f"),
            KeySpec::ctrl_secondary(KeyCode::Char('d'), "Ctrl+D"),
            KeySpec::ctrl_alias(KeyCode::Char('D')),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "page",
            "Page",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: HelpModalAction::JumpTop,
        keys: &[
            KeySpec::plain(KeyCode::Home, "Home"),
            KeySpec::plain_secondary(KeyCode::Char('g'), "g"),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "jump",
            "Top/Bot",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: HelpModalAction::JumpBottom,
        keys: &[
            KeySpec::plain(KeyCode::End, "End"),
            KeySpec::plain_secondary(KeyCode::Char('G'), "G"),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "jump",
            "Top/Bot",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: HelpModalAction::Close,
        keys: &[
            KeySpec::plain(KeyCode::Char('?'), "?"),
            KeySpec::plain(KeyCode::Esc, "Esc"),
            KeySpec::plain(KeyCode::Char('q'), "q"),
            KeySpec::plain_alias(KeyCode::Char('Q')),
            KeySpec::plain_alias(KeyCode::Enter),
            KeySpec::any_mod(KeyCode::F(1), "F1"),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::pinned_right("Close", FooterKeyMode::All)),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalSwitcherAction {
    ToggleManager,
    CycleNext,
    Close,
    MoveUp,
    MoveDown,
    Select,
    JumpDigit,
    ToggleSsh,
    ManageMounts,
    OpenHelp,
}

pub const TERMINAL_SWITCHER_BINDINGS: &[KeyBinding<TerminalSwitcherAction>] = &[
    KeyBinding {
        action: TerminalSwitcherAction::ToggleManager,
        keys: TERMINAL_TOGGLE_KEYS,
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: TerminalSwitcherAction::CycleNext,
        keys: TERMINAL_SWITCHER_KEYS,
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "next",
            "Next",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalSwitcherAction::Select,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "switch",
            "Switch",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalSwitcherAction::JumpDigit,
        keys: &[KeySpec::digit_range('1', '9', "1–9")],
        help: HelpDoc::Group {
            id: "switcher",
            description: "Jump to terminal tab / toggle SSH or edit Mounts (restart) / Help",
        },
        footer: Some(FooterHintSpec::optional_group(
            "switch",
            "Switch",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalSwitcherAction::ToggleSsh,
        keys: &[
            KeySpec::plain(KeyCode::Char('s'), "s"),
            KeySpec::plain_alias(KeyCode::Char('S')),
        ],
        help: HelpDoc::GroupMember("switcher"),
        footer: Some(FooterHintSpec::optional(
            "SSH (restart)",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalSwitcherAction::ManageMounts,
        keys: &[
            KeySpec::plain(KeyCode::Char('m'), "m"),
            KeySpec::plain_alias(KeyCode::Char('M')),
        ],
        help: HelpDoc::GroupMember("switcher"),
        footer: Some(FooterHintSpec::optional(
            "Mounts (restart)",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalSwitcherAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
            KeySpec::plain_secondary(KeyCode::BackTab, "Shift+Tab"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: TerminalSwitcherAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Tab, "Tab"),
            KeySpec::plain_secondary(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional_group(
            "next",
            "Next",
            FooterKeyMode::First,
        )),
    },
    KeyBinding {
        action: TerminalSwitcherAction::OpenHelp,
        keys: HELP_OPEN_KEYS,
        help: HelpDoc::GroupMember("switcher"),
        footer: Some(FooterHintSpec::optional("Help", FooterKeyMode::First)),
    },
    KeyBinding {
        action: TerminalSwitcherAction::Close,
        keys: &[
            KeySpec::plain(KeyCode::Esc, "Esc"),
            KeySpec::plain_alias(KeyCode::Char('q')),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::pinned_right("Close", FooterKeyMode::First)),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsModalAction {
    Close,
    MoveUp,
    MoveDown,
    OpenNotifications,
    SuspendNow,
    RestoreSaved,
    DiscardSaved,
    PrevValue,
    NextValue,
    Activate,
}

pub const OPTIONS_MODAL_BINDINGS: &[KeyBinding<OptionsModalAction>] = &[
    KeyBinding {
        action: OptionsModalAction::Close,
        keys: &[
            KeySpec::plain(KeyCode::Esc, "Esc"),
            KeySpec::plain_alias(KeyCode::Char('q')),
            KeySpec::plain_alias(KeyCode::Char('o')),
            KeySpec::plain_alias(KeyCode::Char('O')),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::OpenNotifications,
        keys: &[
            KeySpec::plain(KeyCode::Char('n'), "n"),
            KeySpec::plain_alias(KeyCode::Char('N')),
        ],
        help: HelpDoc::Row {
            description: "Open Notifications settings (OS, OSC, Bell, ntfy.sh, [t] test)",
        },
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::SuspendNow,
        keys: &[
            KeySpec::plain(KeyCode::Char('S'), "S"),
            KeySpec::plain_alias(KeyCode::Char('s')),
        ],
        help: HelpDoc::Group {
            id: "snapshots",
            description: "Stop & Save now / Restore saved snapshot / Discard snapshot",
        },
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::RestoreSaved,
        keys: &[
            KeySpec::plain(KeyCode::Char('R'), "R"),
            KeySpec::plain_alias(KeyCode::Char('r')),
        ],
        help: HelpDoc::GroupMember("snapshots"),
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::DiscardSaved,
        keys: &[
            KeySpec::plain(KeyCode::Char('X'), "X"),
            KeySpec::plain_alias(KeyCode::Char('x')),
        ],
        help: HelpDoc::GroupMember("snapshots"),
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::PrevValue,
        keys: &[KeySpec::plain(KeyCode::Left, "←")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::NextValue,
        keys: &[KeySpec::plain(KeyCode::Right, "→")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: OptionsModalAction::Activate,
        keys: &[
            KeySpec::plain(KeyCode::Enter, "Enter"),
            KeySpec::plain(KeyCode::Char(' '), "Space"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildPickerAction {
    Close,
    MoveUp,
    MoveDown,
    ToggleNoCache,
    ChangeRepoDir,
    StartBuild,
}

pub const BUILD_PICKER_BINDINGS: &[KeyBinding<BuildPickerAction>] = &[
    KeyBinding {
        action: BuildPickerAction::Close,
        keys: &[KeySpec::plain(KeyCode::Esc, "Esc")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: BuildPickerAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: BuildPickerAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: BuildPickerAction::ToggleNoCache,
        keys: &[
            KeySpec::plain(KeyCode::Char('c'), "c"),
            KeySpec::plain_secondary(KeyCode::Char(' '), "Space"),
        ],
        help: HelpDoc::Group {
            id: "build_opts",
            description: "Toggle --no-cache / change repository folder",
        },
        footer: None,
    },
    KeyBinding {
        action: BuildPickerAction::ChangeRepoDir,
        keys: &[KeySpec::plain(KeyCode::Char('d'), "d")],
        help: HelpDoc::GroupMember("build_opts"),
        footer: None,
    },
    KeyBinding {
        action: BuildPickerAction::StartBuild,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Hidden,
        footer: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirPromptAction {
    Close,
    Autocomplete,
    OpenBrowser,
    PrevSuggestion,
    NextSuggestion,
    Backspace,
    ClearInput,
    Submit,
}

pub const DIR_PROMPT_BINDINGS: &[KeyBinding<DirPromptAction>] = &[
    KeyBinding {
        action: DirPromptAction::Close,
        keys: &[KeySpec::plain(KeyCode::Esc, "Esc")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::Autocomplete,
        keys: &[KeySpec::plain(KeyCode::Tab, "Tab")],
        help: HelpDoc::Row {
            description: "Autocomplete filesystem path",
        },
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::OpenBrowser,
        keys: &[
            KeySpec::ctrl(KeyCode::Char('b'), "Ctrl+B"),
            KeySpec::ctrl_alias(KeyCode::Char('B')),
        ],
        help: HelpDoc::Row {
            description:
                "Open visual directory browser (Space pick, Ctrl+N new dir, Ctrl+H hidden)",
        },
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::PrevSuggestion,
        keys: &[KeySpec::plain(KeyCode::Up, "↑")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::NextSuggestion,
        keys: &[KeySpec::plain(KeyCode::Down, "↓")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::Backspace,
        keys: &[KeySpec::plain(KeyCode::Backspace, "Backspace")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::ClearInput,
        keys: &[
            KeySpec::ctrl(KeyCode::Char('u'), "Ctrl+U"),
            KeySpec::ctrl_alias(KeyCode::Char('U')),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPromptAction::Submit,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Hidden,
        footer: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirPickerAction {
    Close,
    MoveUp,
    MoveDown,
    GoParent,
    OpenSubdir,
    Activate,
    PickHighlighted,
    NewFolder,
    Backspace,
    ClearFilter,
    ToggleHidden,
}

pub const DIR_PICKER_BINDINGS: &[KeyBinding<DirPickerAction>] = &[
    KeyBinding {
        action: DirPickerAction::Close,
        keys: &[
            KeySpec::plain(KeyCode::Esc, "Esc"),
            KeySpec::ctrl(KeyCode::Char('b'), "Ctrl+B"),
            KeySpec::ctrl_alias(KeyCode::Char('B')),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::MoveUp,
        keys: &[KeySpec::plain(KeyCode::Up, "↑")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::MoveDown,
        keys: &[KeySpec::plain(KeyCode::Down, "↓")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::GoParent,
        keys: &[KeySpec::plain(KeyCode::Left, "←")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::OpenSubdir,
        keys: &[KeySpec::plain(KeyCode::Right, "→")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::Activate,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::PickHighlighted,
        keys: &[KeySpec::plain(KeyCode::Char(' '), "Space")],
        help: HelpDoc::Group {
            id: "picker",
            description: "Pick highlighted dir / create new folder / toggle hidden dotfiles",
        },
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::NewFolder,
        keys: &[
            KeySpec::ctrl(KeyCode::Char('n'), "Ctrl+N"),
            KeySpec::ctrl_alias(KeyCode::Char('N')),
        ],
        help: HelpDoc::GroupMember("picker"),
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::Backspace,
        keys: &[KeySpec::plain(KeyCode::Backspace, "Backspace")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::ClearFilter,
        keys: &[
            KeySpec::ctrl(KeyCode::Char('u'), "Ctrl+U"),
            KeySpec::ctrl_alias(KeyCode::Char('U')),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerAction::ToggleHidden,
        keys: &[
            KeySpec::ctrl(KeyCode::Char('h'), "Ctrl+H"),
            KeySpec::ctrl_alias(KeyCode::Char('H')),
        ],
        help: HelpDoc::GroupMember("picker"),
        footer: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirPickerNewDirAction {
    Cancel,
    Submit,
    Backspace,
    ClearInput,
}

pub const DIR_PICKER_NEW_DIR_BINDINGS: &[KeyBinding<DirPickerNewDirAction>] = &[
    KeyBinding {
        action: DirPickerNewDirAction::Cancel,
        keys: &[KeySpec::plain(KeyCode::Esc, "Esc")],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::pinned_right("Cancel", FooterKeyMode::First)),
    },
    KeyBinding {
        action: DirPickerNewDirAction::Submit,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional("Create", FooterKeyMode::First)),
    },
    KeyBinding {
        action: DirPickerNewDirAction::Backspace,
        keys: &[KeySpec::plain(KeyCode::Backspace, "Backspace")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: DirPickerNewDirAction::ClearInput,
        keys: &[
            KeySpec::ctrl(KeyCode::Char('u'), "Ctrl+U"),
            KeySpec::ctrl_alias(KeyCode::Char('U')),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::optional("Clear", FooterKeyMode::First)),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountsModalAction {
    MoveUp,
    MoveDown,
    AddMount,
    RemoveMount,
    ToggleReadOnly,
    Apply,
    Activate,
    Close,
}

pub const MOUNTS_MODAL_BINDINGS: &[KeyBinding<MountsModalAction>] = &[
    KeyBinding {
        action: MountsModalAction::MoveUp,
        keys: &[
            KeySpec::plain(KeyCode::Up, "↑"),
            KeySpec::plain_secondary(KeyCode::Char('k'), "k"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: MountsModalAction::MoveDown,
        keys: &[
            KeySpec::plain(KeyCode::Down, "↓"),
            KeySpec::plain_secondary(KeyCode::Char('j'), "j"),
        ],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: MountsModalAction::AddMount,
        keys: &[
            KeySpec::plain(KeyCode::Char('a'), "a"),
            KeySpec::plain_alias(KeyCode::Char('A')),
            KeySpec::plain_secondary(KeyCode::Char('+'), "+"),
        ],
        help: HelpDoc::Group {
            id: "mounts_edit",
            description: "Add extra dir / remove dir / toggle ro↔rw / apply & restart",
        },
        footer: Some(FooterHintSpec::optional("Add", FooterKeyMode::First)),
    },
    KeyBinding {
        action: MountsModalAction::RemoveMount,
        keys: &[
            KeySpec::plain(KeyCode::Char('d'), "d"),
            KeySpec::plain_alias(KeyCode::Char('D')),
            KeySpec::plain_alias(KeyCode::Backspace),
            KeySpec::plain_alias(KeyCode::Delete),
        ],
        help: HelpDoc::GroupMember("mounts_edit"),
        footer: Some(FooterHintSpec::optional("Remove", FooterKeyMode::First)),
    },
    KeyBinding {
        action: MountsModalAction::ToggleReadOnly,
        keys: &[
            KeySpec::plain(KeyCode::Char('r'), "r"),
            KeySpec::plain_alias(KeyCode::Char('R')),
            KeySpec::plain_secondary(KeyCode::Char(' '), "Space"),
        ],
        help: HelpDoc::GroupMember("mounts_edit"),
        footer: Some(FooterHintSpec::optional("ro/rw", FooterKeyMode::First)),
    },
    KeyBinding {
        action: MountsModalAction::Apply,
        keys: &[
            KeySpec::plain(KeyCode::Char('s'), "s"),
            KeySpec::plain_alias(KeyCode::Char('S')),
        ],
        help: HelpDoc::GroupMember("mounts_edit"),
        footer: None,
    },
    KeyBinding {
        action: MountsModalAction::Activate,
        keys: &[KeySpec::plain(KeyCode::Enter, "Enter")],
        help: HelpDoc::Hidden,
        footer: None,
    },
    KeyBinding {
        action: MountsModalAction::Close,
        keys: &[
            KeySpec::plain(KeyCode::Esc, "Esc"),
            KeySpec::plain_alias(KeyCode::Char('q')),
            KeySpec::plain_alias(KeyCode::Char('Q')),
        ],
        help: HelpDoc::Hidden,
        footer: Some(FooterHintSpec::pinned_right("Close", FooterKeyMode::First)),
    },
];

// ---------------------------------------------------------------------------
// Resolution & formatting helpers
// ---------------------------------------------------------------------------

pub fn matches_any_spec(specs: &[KeySpec], key: KeyEvent) -> bool {
    specs.iter().any(|s| s.matcher.matches(key))
}

pub fn resolve_binding<A: Copy>(bindings: &[KeyBinding<A>], key: KeyEvent) -> Option<A> {
    bindings
        .iter()
        .find(|b| matches_any_spec(b.keys, key))
        .map(|b| b.action)
}

pub fn is_mouse_toggle_key(key: KeyEvent) -> bool {
    matches_any_spec(MOUSE_TOGGLE_KEYS, key)
}

pub fn is_terminal_toggle_key(key: KeyEvent) -> bool {
    matches_any_spec(TERMINAL_TOGGLE_KEYS, key)
}

pub fn is_terminal_switcher_key(key: KeyEvent) -> bool {
    matches_any_spec(TERMINAL_SWITCHER_KEYS, key)
}

pub fn is_ctrl_c_key(key: KeyEvent) -> bool {
    matches_any_spec(CTRL_C_KEYS, key)
}

/// Formats visible `KeySpec` labels (up to `max_count`, or all if `0`) separated by `sep`.
pub fn format_specs_joined(specs: &[KeySpec], sep: &str, max_count: usize) -> String {
    let mut labels: Vec<&str> = Vec::new();
    for spec in specs {
        if let Some(lbl) = spec.label {
            if !labels.contains(&lbl) {
                labels.push(lbl);
                if max_count > 0 && labels.len() >= max_count {
                    break;
                }
            }
        }
    }
    labels.join(sep)
}

/// Collapses runs of 3+ consecutive single ASCII digits (e.g. `1, 2, 3, 4` -> `1–4`).
fn collapse_digit_runs(labels: &[&str]) -> Vec<String> {
    let as_digit = |s: &str| -> Option<u8> {
        let b = s.as_bytes();
        if b.len() == 1 && b[0].is_ascii_digit() {
            Some(b[0])
        } else {
            None
        }
    };

    let mut out = Vec::with_capacity(labels.len());
    let mut i = 0;
    while i < labels.len() {
        if let Some(start_d) = as_digit(labels[i]) {
            let mut end_idx = i;
            let mut prev_d = start_d;
            while end_idx + 1 < labels.len() {
                if let Some(next_d) = as_digit(labels[end_idx + 1]) {
                    if next_d == prev_d + 1 {
                        prev_d = next_d;
                        end_idx += 1;
                        continue;
                    }
                }
                break;
            }
            if end_idx - i >= 2 {
                out.push(format!("{}–{}", start_d as char, prev_d as char));
                i = end_idx + 1;
                continue;
            }
        }
        out.push(labels[i].to_string());
        i += 1;
    }
    out
}

fn format_help_keys_from_specs(specs: &[&KeySpec]) -> String {
    let mut primary: Vec<&str> = Vec::new();
    let mut secondary: Vec<&str> = Vec::new();
    for spec in specs {
        let Some(lbl) = spec.label else {
            continue;
        };
        if spec.secondary {
            if !primary.contains(&lbl) && !secondary.contains(&lbl) {
                secondary.push(lbl);
            }
        } else if !primary.contains(&lbl) {
            primary.push(lbl);
        }
    }
    let mut combined = collapse_digit_runs(&primary);
    combined.extend(collapse_digit_runs(&secondary));

    let spaced = combined.join(" / ");
    if spaced.chars().count() <= 22 {
        spaced
    } else {
        combined.join("/")
    }
}

/// Generates Help modal rows directly from a `KeyBinding` slice.
pub fn help_entries_from_bindings<A: Copy>(
    bindings: &[KeyBinding<A>],
    prefix: Option<&str>,
) -> Vec<GeneratedHelpRow> {
    let mut rows: Vec<GeneratedHelpRow> = Vec::new();
    for (idx, b) in bindings.iter().enumerate() {
        match b.help {
            HelpDoc::Row { description } => {
                let specs: Vec<&KeySpec> = b.keys.iter().collect();
                let keys_str = format_help_keys_from_specs(&specs);
                if !keys_str.is_empty() {
                    let keys = match prefix {
                        Some(p) => format!("{p}: {keys_str}"),
                        None => keys_str,
                    };
                    rows.push(GeneratedHelpRow { keys, description });
                }
            }
            HelpDoc::Group { id, description } => {
                let mut specs: Vec<&KeySpec> = b.keys.iter().collect();
                for other in &bindings[idx + 1..] {
                    if matches!(other.help, HelpDoc::GroupMember(mid) if mid == id) {
                        specs.extend(other.keys.iter());
                    }
                }
                let keys_str = format_help_keys_from_specs(&specs);
                if !keys_str.is_empty() {
                    let keys = match prefix {
                        Some(p) => format!("{p}: {keys_str}"),
                        None => keys_str,
                    };
                    rows.push(GeneratedHelpRow { keys, description });
                }
            }
            HelpDoc::GroupMember(_) | HelpDoc::Hidden => {}
        }
    }
    rows
}

/// Looks up the formatted key prefix for a specific action in a binding table.
pub fn keys_for_action<A: Copy + PartialEq>(
    bindings: &[KeyBinding<A>],
    action: A,
    mode: FooterKeyMode,
) -> String {
    let Some(b) = bindings.iter().find(|b| b.action == action) else {
        return String::new();
    };
    let max_count = match mode {
        FooterKeyMode::First => 1,
        FooterKeyMode::All => 0,
    };
    format_specs_joined(b.keys, "/", max_count)
}

/// Extracts `(optional_hints, pinned_right_hints)` directly from a `KeyBinding` slice.
pub fn footer_hints_from_bindings<A: Copy>(
    bindings: &[KeyBinding<A>],
) -> (Vec<String>, Vec<String>) {
    let mut optional = Vec::new();
    let mut pinned_right = Vec::new();
    let mut emitted_groups: Vec<&str> = Vec::new();

    for (idx, b) in bindings.iter().enumerate() {
        let Some(hint) = b.footer else {
            continue;
        };
        let keys_str = if let Some(gid) = hint.group_id {
            if emitted_groups.contains(&gid) {
                continue;
            }
            emitted_groups.push(gid);
            let mut parts: Vec<String> = Vec::new();
            let push_keys =
                |binding: &KeyBinding<A>, mode: FooterKeyMode, out: &mut Vec<String>| {
                    let max_c = match mode {
                        FooterKeyMode::First => 1,
                        FooterKeyMode::All => 0,
                    };
                    let s = format_specs_joined(binding.keys, "/", max_c);
                    if !s.is_empty() && !out.contains(&s) {
                        out.push(s);
                    }
                };
            push_keys(b, hint.key_mode, &mut parts);
            for other in &bindings[idx + 1..] {
                if let Some(oh) = other.footer {
                    if oh.group_id == Some(gid) {
                        push_keys(other, oh.key_mode, &mut parts);
                    }
                }
            }
            parts.join("/")
        } else {
            let max_c = match hint.key_mode {
                FooterKeyMode::First => 1,
                FooterKeyMode::All => 0,
            };
            format_specs_joined(b.keys, "/", max_c)
        };

        if keys_str.is_empty() {
            continue;
        }
        let chip = format!("{keys_str}: {}", hint.verb);
        if hint.pinned_right {
            pinned_right.push(chip);
        } else {
            optional.push(chip);
        }
    }

    (optional, pinned_right)
}

/// Generates `(pinned_left, optional, pinned_right)` footer hint chips for Manager tabs
/// using the exact keys declared in `GLOBAL_BINDINGS`, `LAUNCH_BINDINGS`, `SESSIONS_BINDINGS`,
/// and `WORKSPACES_BINDINGS`.
pub fn manager_footer_hints(
    tab: Tab,
    search_active: bool,
    has_active_filter: bool,
    open_terminals: usize,
    mouse_capture_enabled: bool,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let pinned_left = if mouse_capture_enabled {
        Vec::new()
    } else {
        vec!["[SEL MODE]".to_string()]
    };

    let esc_key = keys_for_action(GLOBAL_BINDINGS, GlobalAction::Escape, FooterKeyMode::First);
    let help_chip = format!(
        "{}: Help",
        keys_for_action(
            GLOBAL_BINDINGS,
            GlobalAction::OpenHelp,
            FooterKeyMode::First
        )
    );
    let quit_chip = format!(
        "{}: Quit",
        keys_for_action(GLOBAL_BINDINGS, GlobalAction::Quit, FooterKeyMode::First)
    );
    let build_chip = format!(
        "{}: Build",
        keys_for_action(
            GLOBAL_BINDINGS,
            GlobalAction::OpenBuild,
            FooterKeyMode::First
        )
    );
    let opts_chip = format!(
        "{}: Options",
        keys_for_action(
            GLOBAL_BINDINGS,
            GlobalAction::OpenOptions,
            FooterKeyMode::First
        )
    );
    let refresh_chip = format!(
        "{}: Refresh",
        keys_for_action(
            GLOBAL_BINDINGS,
            GlobalAction::ForceRefresh,
            FooterKeyMode::First
        )
    );
    let select_chip = format!(
        "{}: Select",
        keys_for_action(
            GLOBAL_BINDINGS,
            GlobalAction::ToggleMouseCapture,
            FooterKeyMode::First
        )
    );
    let term_chip = (open_terminals > 0 && tab != Tab::Terminal).then(|| {
        format!(
            "{}: Term ({open_terminals})",
            format_specs_joined(TERMINAL_TOGGLE_KEYS, "/", 2)
        )
    });
    let tabs_chip = (open_terminals > 0 && tab != Tab::Terminal).then(|| {
        format!(
            "{}: Tabs",
            format_specs_joined(TERMINAL_SWITCHER_KEYS, "/", 2)
        )
    });

    let mut optional: Vec<String> = Vec::new();
    let pinned_right: Vec<String>;

    match tab {
        Tab::Launch => {
            let run = format!(
                "{}: Run",
                keys_for_action(LAUNCH_BINDINGS, LaunchKeyAction::Run, FooterKeyMode::First)
            );
            let folder = format!(
                "{}: Folder",
                keys_for_action(
                    LAUNCH_BINDINGS,
                    LaunchKeyAction::SelectWorkspace,
                    FooterKeyMode::First
                )
            );
            let mounts = format!(
                "{}: Mounts",
                keys_for_action(
                    LAUNCH_BINDINGS,
                    LaunchKeyAction::ManageMounts,
                    FooterKeyMode::First
                )
            );
            let profile = format!(
                "{}: Profile",
                keys_for_action(
                    LAUNCH_BINDINGS,
                    LaunchKeyAction::SelectProfile,
                    FooterKeyMode::First
                )
            );
            let mode = format!(
                "{}: Mode",
                keys_for_action(
                    LAUNCH_BINDINGS,
                    LaunchKeyAction::ToggleSessionMode,
                    FooterKeyMode::First
                )
            );
            let ssh = format!(
                "{}: SSH",
                keys_for_action(
                    LAUNCH_BINDINGS,
                    LaunchKeyAction::ToggleSsh,
                    FooterKeyMode::First
                )
            );
            let hooks = format!(
                "{}: Hooks",
                keys_for_action(
                    LAUNCH_BINDINGS,
                    LaunchKeyAction::ToggleHooks,
                    FooterKeyMode::First
                )
            );
            let tab_key =
                keys_for_action(GLOBAL_BINDINGS, GlobalAction::NextTab, FooterKeyMode::First);
            optional.extend([
                run,
                folder,
                mounts,
                profile,
                build_chip,
                opts_chip,
                mode,
                ssh,
                hooks,
                refresh_chip,
                format!("{tab_key}/1-4: Tabs"),
            ]);
            if let Some(c) = term_chip {
                optional.push(c);
            }
            if let Some(c) = tabs_chip {
                optional.push(c);
            }
            if mouse_capture_enabled {
                optional.push(select_chip);
            }
            pinned_right = vec![help_chip, quit_chip];
        }
        Tab::Sessions => {
            if search_active {
                optional.extend([
                    "Type to filter".to_string(),
                    "↑/↓: Select".to_string(),
                    "Backspace/Ctrl+U: Edit".to_string(),
                    "Enter: Lock".to_string(),
                ]);
                pinned_right = vec![format!("{esc_key}: Clear")];
            } else {
                let (mut sess_opt, _) = footer_hints_from_bindings(SESSIONS_BINDINGS);
                if has_active_filter {
                    let scope_key = keys_for_action(
                        SESSIONS_BINDINGS,
                        SessionsKeyAction::ToggleProjectScope,
                        FooterKeyMode::First,
                    );
                    let old_scope = format!("{scope_key}: Scope");
                    for item in &mut sess_opt {
                        if *item == old_scope {
                            *item = format!("{scope_key}: Clear Scope");
                        }
                    }
                    // Prioritize core filter/clear actions when scoped or searching
                    let dir_chip = format!(
                        "{}: Dir",
                        keys_for_action(
                            SESSIONS_BINDINGS,
                            SessionsKeyAction::ResumeInDir,
                            FooterKeyMode::First
                        )
                    );
                    sess_opt.retain(|s| s != &dir_chip && !s.ends_with(": Live"));
                    sess_opt.push(format!("{esc_key}: Clear"));
                } else {
                    // Keep Search & Scope ahead of Live/Dir for narrow terminals
                    let live_pos = sess_opt.iter().position(|s| s.ends_with(": Live"));
                    let dir_pos = sess_opt.iter().position(|s| s.ends_with(": Dir"));
                    if let Some(dp) = dir_pos {
                        let chip = sess_opt.remove(dp);
                        sess_opt.push(chip);
                    }
                    if let Some(lp) = live_pos {
                        if lp < sess_opt.len() {
                            let chip = sess_opt.remove(lp);
                            sess_opt.push(chip);
                        }
                    }
                }
                optional.extend(sess_opt);
                if let Some(c) = term_chip {
                    optional.push(c);
                }
                if !has_active_filter {
                    if let Some(c) = tabs_chip {
                        optional.push(c);
                    }
                }
                if mouse_capture_enabled {
                    optional.push(select_chip);
                }
                pinned_right = vec![help_chip, quit_chip];
            }
        }
        Tab::Workspaces => {
            if search_active {
                optional.extend([
                    "Type to filter projects".to_string(),
                    "↑/↓: Select".to_string(),
                    "Backspace/Ctrl+U: Edit".to_string(),
                    "Enter: Lock".to_string(),
                ]);
                pinned_right = vec![format!("{esc_key}: Clear")];
            } else {
                let (ws_opt, _) = footer_hints_from_bindings(WORKSPACES_BINDINGS);
                // Put Activate, Sessions, Search, Pane/Fold first in priority order
                let activate = format!(
                    "{}: Activate",
                    keys_for_action(
                        WORKSPACES_BINDINGS,
                        WorkspacesKeyAction::Activate,
                        FooterKeyMode::First
                    )
                );
                let sessions = format!(
                    "{}: Sessions",
                    keys_for_action(
                        WORKSPACES_BINDINGS,
                        WorkspacesKeyAction::ViewProjectSessions,
                        FooterKeyMode::First
                    )
                );
                let search = format!(
                    "{}: Search",
                    keys_for_action(
                        WORKSPACES_BINDINGS,
                        WorkspacesKeyAction::StartSearch,
                        FooterKeyMode::First
                    )
                );
                optional.extend([activate.clone(), sessions.clone(), search.clone()]);
                for chip in ws_opt {
                    if chip != activate && chip != sessions && chip != search {
                        if has_active_filter && !chip.ends_with(": Pane/Fold") {
                            continue;
                        }
                        optional.push(chip);
                    }
                }
                if has_active_filter {
                    optional.push(format!("{esc_key}: Clear"));
                } else if let Some(c) = term_chip {
                    optional.push(c);
                }
                if mouse_capture_enabled {
                    optional.push(select_chip);
                }
                pinned_right = vec![help_chip, quit_chip];
            }
        }
        Tab::Terminal => {
            let tab_key =
                keys_for_action(GLOBAL_BINDINGS, GlobalAction::NextTab, FooterKeyMode::First);
            optional.extend([format!("{tab_key}/1-3: Manager"), build_chip, opts_chip]);
            if mouse_capture_enabled {
                optional.push(select_chip);
            }
            pinned_right = vec![help_chip, quit_chip];
        }
    }

    (pinned_left, optional, pinned_right)
}

/// Green leading pill on Tab 4 (`" F12/Ctrl+\: Manager "`), derived from `TERMINAL_TOGGLE_KEYS`.
pub fn terminal_manager_pill_label() -> String {
    format!(
        " {}: Manager ",
        format_specs_joined(TERMINAL_TOGGLE_KEYS, "/", 2)
    )
}

/// Returns `(optional, pinned_right)` footer hint chips for active Tab 4, derived from `TERMINAL_BINDINGS`.
pub fn terminal_footer_hints(mouse_capture_enabled: bool) -> (Vec<String>, Vec<String>) {
    let (mut optional, pinned_right) = footer_hints_from_bindings(TERMINAL_BINDINGS);
    if !mouse_capture_enabled {
        let mouse_key = keys_for_action(
            TERMINAL_BINDINGS,
            TerminalKeyAction::ToggleMouseCapture,
            FooterKeyMode::First,
        );
        let old = format!("{mouse_key}: Select");
        for chip in &mut optional {
            if *chip == old {
                *chip = format!("{mouse_key}: Mouse");
            }
        }
    }
    optional.push("Ctrl+B d: Detach".to_string());
    (optional, pinned_right)
}

/// Footer hint chips for the Help modal, derived from `HELP_MODAL_BINDINGS`.
pub fn help_modal_footer_hints() -> (Vec<String>, Vec<String>) {
    let (optional, mut pinned_right) = footer_hints_from_bindings(HELP_MODAL_BINDINGS);
    // Keep Close chip compact (`?/Esc/q: Close`, omitting F1 duplicate in the bottom bar)
    let close_keys = keys_for_action(
        HELP_MODAL_BINDINGS,
        HelpModalAction::Close,
        FooterKeyMode::All,
    );
    let compact_close: Vec<&str> = close_keys.split('/').take(3).collect();
    if !compact_close.is_empty() {
        pinned_right = vec![format!("{}: Close", compact_close.join("/"))];
    }
    (optional, pinned_right)
}

/// Footer hint line for the Terminal Quick-Switch modal, derived from `TERMINAL_SWITCHER_BINDINGS`.
pub fn terminal_switcher_footer_text() -> String {
    let (mut optional, pinned_right) = footer_hints_from_bindings(TERMINAL_SWITCHER_BINDINGS);
    // Put Switch (`Enter/1–9: Switch`) before `SSH (restart)` and `Mounts (restart)`
    if let Some(pos) = optional.iter().position(|s| s.ends_with(": Switch")) {
        let chip = optional.remove(pos);
        optional.insert(0, chip);
    }
    if let Some(pos) = optional.iter().position(|s| s.ends_with(": SSH (restart)")) {
        let chip = optional.remove(pos);
        optional.insert(1.min(optional.len()), chip);
    }
    if let Some(pos) = optional
        .iter()
        .position(|s| s.ends_with(": Mounts (restart)"))
    {
        let chip = optional.remove(pos);
        optional.insert(2.min(optional.len()), chip);
    }
    optional.extend(pinned_right);
    optional.join(" | ")
}

/// Footer hint chips for the Mounts Manager modal, derived from `MOUNTS_MODAL_BINDINGS`.
pub fn mounts_modal_footer_hints(is_live: bool, has_changes: bool) -> (Vec<String>, Vec<String>) {
    let add_key = keys_for_action(
        MOUNTS_MODAL_BINDINGS,
        MountsModalAction::AddMount,
        FooterKeyMode::First,
    );
    let rem_key = keys_for_action(
        MOUNTS_MODAL_BINDINGS,
        MountsModalAction::RemoveMount,
        FooterKeyMode::First,
    );
    let ro_key = keys_for_action(
        MOUNTS_MODAL_BINDINGS,
        MountsModalAction::ToggleReadOnly,
        FooterKeyMode::All,
    );
    let apply_key = keys_for_action(
        MOUNTS_MODAL_BINDINGS,
        MountsModalAction::Apply,
        FooterKeyMode::First,
    );
    let close_key = keys_for_action(
        MOUNTS_MODAL_BINDINGS,
        MountsModalAction::Close,
        FooterKeyMode::First,
    );

    let mut optional = vec![
        format!("{add_key}: Add"),
        format!("{rem_key}: Remove"),
        format!("{ro_key}: ro/rw"),
    ];
    let pinned_right = if is_live && has_changes {
        optional.insert(0, format!("{apply_key}: Apply & Restart"));
        vec![format!("{close_key}: Cancel")]
    } else {
        vec![format!("{close_key}: Close")]
    };
    (optional, pinned_right)
}

/// Footer hint chips for the Directory Browser (`Ctrl+B`), derived from `DIR_PICKER_BINDINGS`.
pub fn dir_picker_footer_hints(allow_create: bool) -> (Vec<String>, Vec<String>) {
    let enter_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::Activate,
        FooterKeyMode::First,
    );
    let right_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::OpenSubdir,
        FooterKeyMode::First,
    );
    let space_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::PickHighlighted,
        FooterKeyMode::First,
    );
    let new_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::NewFolder,
        FooterKeyMode::First,
    );
    let left_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::GoParent,
        FooterKeyMode::First,
    );
    let hidden_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::ToggleHidden,
        FooterKeyMode::First,
    );
    let up_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::MoveUp,
        FooterKeyMode::First,
    );
    let down_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::MoveDown,
        FooterKeyMode::First,
    );
    let close_key = keys_for_action(
        DIR_PICKER_BINDINGS,
        DirPickerAction::Close,
        FooterKeyMode::First,
    );

    let mut optional = vec![
        format!("{enter_key}/{right_key}: Open"),
        format!("{space_key}: Pick"),
    ];
    if allow_create {
        optional.push(format!("{new_key}: New Dir"));
    }
    optional.extend([
        format!("{left_key}: Parent"),
        format!("{hidden_key}: Hidden"),
        format!("{up_key}/{down_key}: Move"),
    ]);

    let pinned_right = vec![format!("{close_key}: Back")];
    (optional, pinned_right)
}

/// Footer hint chips for inline New Folder mode inside the Directory Browser,
/// derived from `DIR_PICKER_NEW_DIR_BINDINGS`.
pub fn dir_picker_new_dir_footer_hints() -> (Vec<String>, Vec<String>) {
    footer_hints_from_bindings(DIR_PICKER_NEW_DIR_BINDINGS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_no_shadowed_bindings<A: Copy + PartialEq + std::fmt::Debug>(
        scope_name: &str,
        bindings: &[KeyBinding<A>],
    ) {
        for binding in bindings {
            assert!(
                !binding.keys.is_empty(),
                "{scope_name} action {:?} has empty keys",
                binding.action
            );
            for spec in binding.keys {
                for ev in spec.matcher.sample_events() {
                    let resolved = resolve_binding(bindings, ev);
                    assert_eq!(
                        resolved,
                        Some(binding.action),
                        "{scope_name}: key {:?} for {:?} resolved to {:?} (shadowed/conflicting binding)",
                        ev,
                        binding.action,
                        resolved
                    );
                }
            }
        }
    }

    #[test]
    fn all_binding_tables_have_zero_shadowed_or_conflicting_keys() {
        assert_no_shadowed_bindings("GLOBAL", GLOBAL_BINDINGS);
        assert_no_shadowed_bindings("LAUNCH", LAUNCH_BINDINGS);
        assert_no_shadowed_bindings("SESSIONS", SESSIONS_BINDINGS);
        assert_no_shadowed_bindings("WORKSPACES", WORKSPACES_BINDINGS);
        assert_no_shadowed_bindings("TERMINAL", TERMINAL_BINDINGS);
        assert_no_shadowed_bindings("HELP_MODAL", HELP_MODAL_BINDINGS);
        assert_no_shadowed_bindings("TERMINAL_SWITCHER", TERMINAL_SWITCHER_BINDINGS);
        assert_no_shadowed_bindings("OPTIONS_MODAL", OPTIONS_MODAL_BINDINGS);
        assert_no_shadowed_bindings("BUILD_PICKER", BUILD_PICKER_BINDINGS);
        assert_no_shadowed_bindings("DIR_PROMPT", DIR_PROMPT_BINDINGS);
        assert_no_shadowed_bindings("DIR_PICKER", DIR_PICKER_BINDINGS);
        assert_no_shadowed_bindings("DIR_PICKER_NEW_DIR", DIR_PICKER_NEW_DIR_BINDINGS);
        assert_no_shadowed_bindings("MOUNTS_MODAL", MOUNTS_MODAL_BINDINGS);
    }

    #[test]
    fn compatibility_aliases_and_modifier_guards_work_accurately() {
        // Unix non-CSI-u raw control aliases
        assert_eq!(
            resolve_binding(
                TERMINAL_BINDINGS,
                KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL)
            ),
            Some(TerminalKeyAction::ToggleManager)
        );
        assert!(is_mouse_toggle_key(KeyEvent::new(
            KeyCode::Char('7'),
            KeyModifiers::CONTROL
        )));
        assert!(is_mouse_toggle_key(KeyEvent::new(
            KeyCode::Char('-'),
            KeyModifiers::CONTROL
        )));
        for code in [
            KeyCode::Char('@'),
            KeyCode::Char(' '),
            KeyCode::Char('2'),
            KeyCode::Null,
        ] {
            assert_eq!(
                resolve_binding(
                    TERMINAL_BINDINGS,
                    KeyEvent::new(code, KeyModifiers::CONTROL)
                ),
                Some(TerminalKeyAction::PrevTab)
            );
        }
        assert_eq!(
            resolve_binding(
                TERMINAL_BINDINGS,
                KeyEvent::new(KeyCode::Char('^'), KeyModifiers::CONTROL)
            ),
            Some(TerminalKeyAction::NextTab)
        );

        // Ctrl+Shift+V must NOT trigger Ctrl+V auto image paste
        assert_eq!(
            resolve_binding(
                TERMINAL_BINDINGS,
                KeyEvent::new(
                    KeyCode::Char('V'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT
                )
            ),
            None
        );
        // Ctrl+Alt+Q must NOT trigger Ctrl+Q switcher
        assert_eq!(
            resolve_binding(
                TERMINAL_BINDINGS,
                KeyEvent::new(
                    KeyCode::Char('q'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT
                )
            ),
            None
        );
        // Plain 'c' must NOT match Ctrl+C
        assert_eq!(
            resolve_binding(
                LAUNCH_BINDINGS,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            None
        );
    }

    #[test]
    fn help_and_footer_derivation_formats_groups_and_digit_ranges() {
        let global_rows = help_entries_from_bindings(GLOBAL_BINDINGS, None);
        let tabs_row = global_rows
            .iter()
            .find(|r| r.description.contains("Switch between"))
            .expect("tabs help row");
        assert_eq!(tabs_row.keys, "1–4 / Tab / Shift+Tab");

        let quit_row = global_rows
            .iter()
            .find(|r| r.description.starts_with("Quit"))
            .expect("quit help row");
        assert_eq!(quit_row.keys, "q / Ctrl+C");

        assert_eq!(terminal_manager_pill_label(), " F12/Ctrl+\\: Manager ");
        let (t_opt, t_right) = terminal_footer_hints(true);
        assert!(t_opt.iter().any(|s| s == "F8/Ctrl+Q: Switch"));
        assert!(t_opt.iter().any(|s| s == "F10/F11: Prev/Next"));
        assert!(t_opt.iter().any(|s| s == "Ctrl+V/F7: Img"));
        assert_eq!(t_right, vec!["F1: Help".to_string()]);

        let (_, h_right) = help_modal_footer_hints();
        assert_eq!(h_right, vec!["?/Esc/q: Close".to_string()]);

        let sw_footer = terminal_switcher_footer_text();
        assert!(sw_footer.contains("Enter/1–9: Switch"));
        assert!(sw_footer.contains("m: Mounts (restart)"));
        assert!(sw_footer.contains("?: Help"));
        assert!(sw_footer.contains("Esc: Close"));

        let (dp_opt_create, dp_right) = dir_picker_footer_hints(true);
        assert!(dp_opt_create.iter().any(|s| s == "Ctrl+N: New Dir"));
        assert_eq!(dp_right, vec!["Esc: Back".to_string()]);
        let (dp_opt_no_create, _) = dir_picker_footer_hints(false);
        assert!(!dp_opt_no_create.iter().any(|s| s.contains("Ctrl+N")));

        let (nd_opt, nd_right) = dir_picker_new_dir_footer_hints();
        assert_eq!(
            nd_opt,
            vec!["Enter: Create".to_string(), "Ctrl+U: Clear".to_string()]
        );
        assert_eq!(nd_right, vec!["Esc: Cancel".to_string()]);

        let picker_rows = help_entries_from_bindings(DIR_PICKER_BINDINGS, Some("Dir Browser"));
        assert!(picker_rows
            .iter()
            .any(|r| r.keys.contains("Ctrl+N") && r.description.contains("create new folder")));
    }
}
