use crate::config::{
    resolve_path, NotifyFocusPolicy, QuitBehavior, SessionStartMode, TerminalRefreshMode,
    NOTIFY_COOLDOWN_PRESETS, RECENT_PROJECT_LIMIT_PRESETS,
};
use crate::docker::{is_valid_repo_dir, resolve_extra_mounts, ImageStatus, Tool, BUILDABLE_TOOLS};
use crate::sessions::{format_relative_time, SessionState, SessionTool, StateSource};
use crate::tui::dir_picker::{DirPicker, DirPickerEntry};
use crate::tui::grouping::{
    format_tokens_compact, RecentGroupBy, RecentRow, SessionGroupBy, SessionRow,
};
use crate::tui::help::{
    fit_footer_segments, help_content_line_count, help_modal_outer_height, ordered_help_sections,
};
use crate::tui::keybindings::{
    dir_picker_footer_hints, dir_picker_new_dir_footer_hints, format_specs_joined,
    help_modal_footer_hints, manager_footer_hints, mounts_modal_footer_hints,
    terminal_footer_hints, terminal_manager_pill_label, terminal_switcher_footer_text,
    HELP_OPEN_KEYS, TERMINAL_SWITCHER_KEYS,
};
use crate::tui::terminal::{selection_contains, EmbeddedTerminal};
use crate::tui::{
    ActiveBuild, App, BuildModal, DirPromptModal, DirPromptPurpose, HelpModal, LaunchAction,
    LifecycleModal, MountsModal, MountsModalTarget, NotificationSettingsModal, OptionsModal,
    ProfilePickerModal, SessionFilter, Tab, TerminalSwitcherModal, WorkspacePane,
    TAB4_TOP_BAR_HEIGHT,
};
use chrono::{DateTime, Local, Utc};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap};
use ratatui::Frame;

pub fn render(frame: &mut Frame, app: &App) {
    let modal_open = app.has_modal_open();

    if app.tab == Tab::Terminal && !app.terminals.is_empty() {
        render_embedded_terminal_workspace(frame, app, modal_open);
    } else {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Top header + tabs
                Constraint::Min(10),   // Main content
                Constraint::Length(2), // Status + keybindings footer
            ])
            .split(frame.area());

        render_header(frame, app, chunks[0]);

        match app.tab {
            Tab::Launch => render_launch_tab(frame, app, chunks[1]),
            Tab::Sessions => render_sessions_tab(frame, app, chunks[1]),
            Tab::Workspaces => render_workspaces_tab(frame, app, chunks[1]),
            Tab::Terminal => render_empty_terminal_tab(frame, chunks[1]),
        }

        render_footer(frame, app, chunks[2]);
    }

    if let Some(modal) = &app.lifecycle_modal {
        render_lifecycle_modal(frame, app, modal);
    } else if let Some(modal) = &app.help_modal {
        render_help_modal(frame, modal);
    } else if let Some(modal) = &app.notification_modal {
        render_notification_settings_modal(frame, app, modal);
    } else if let Some(modal) = &app.options_modal {
        render_options_modal(frame, app, modal);
    } else if let Some(build) = app.active_build.as_ref().filter(|b| b.visible) {
        render_build_log_modal(frame, app, build);
    } else if let Some(modal) = &app.build_modal {
        render_build_picker_modal(frame, app, modal);
    } else if let Some(input) = &app.creating_profile_input {
        render_create_profile_modal(frame, input);
    } else if let Some(modal) = &app.profile_picker_modal {
        render_profile_picker_modal(frame, app, modal);
    } else if let Some(modal) = &app.dir_prompt_modal {
        render_dir_prompt_modal(frame, app, modal);
    } else if let Some(modal) = &app.mounts_modal {
        render_mounts_modal(frame, app, modal);
    } else if let Some(modal) = &app.terminal_switcher_modal {
        render_terminal_switcher_modal(frame, app, modal);
    }
}

fn render_header(frame: &mut Frame, app: &App, area: Rect) {
    let live_count = app.all_sessions.iter().filter(|s| s.is_live()).count();
    let perm_count = app
        .all_sessions
        .iter()
        .filter(|s| s.is_live() && matches!(s.state, SessionState::WaitingPermission { .. }))
        .count();

    let sessions_title = if !app.initial_load_done {
        format!(" 2: AI Sessions ({} loading...) ", app.spinner_char())
    } else if perm_count > 0 {
        format!(" 2: AI Sessions ({live_count} live, {perm_count} PERM!) ")
    } else if live_count > 0 {
        format!(" 2: AI Sessions ({live_count} live) ")
    } else {
        format!(" 2: AI Sessions ({}) ", app.all_sessions.len())
    };

    let terminal_title = if app.terminals.is_empty() {
        " 4: Terminal ".to_string()
    } else {
        format!(" 4: Terminal ({}) ", app.terminals.len())
    };

    let titles = vec![
        Line::from(" 1: Launch "),
        Line::from(sessions_title),
        Line::from(" 3: Workspaces & Profiles "),
        Line::from(terminal_title),
    ];

    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(Span::styled(
                    " AI CLI in Docker ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .select(app.tab.index())
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_widget(tabs, area);
}

fn render_launch_tab(frame: &mut Frame, app: &App, area: Rect) {
    let show_mounts_row = area.height >= 15;
    let setup_height = if show_mounts_row { 7 } else { 6 };
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(setup_height), Constraint::Min(8)])
        .split(area);

    // Top: IDE-style Project Setup card (Workspace + Mounts + Profile + SSH + Hooks + Workspace History)
    let ws_display = app.store.format_display_path(&app.active_workspace);
    let (ws_sess_total, ws_sess_live) = app.active_workspace_session_counts();
    let ws_sess_text = if !app.initial_load_done {
        format!("{} loading sessions...", app.spinner_char())
    } else if ws_sess_live > 0 {
        format!("{ws_sess_total} sessions ({ws_sess_live} live)")
    } else if ws_sess_total == 1 {
        "1 session".to_string()
    } else {
        format!("{ws_sess_total} sessions")
    };

    let primary_name = app.store.unique_workspace_name(&app.active_workspace);
    let resolved_mounts = resolve_extra_mounts(
        &app.store,
        &app.active_workspace,
        &primary_name,
        &app.active_extra_mounts,
    );
    let mounts_summary = if resolved_mounts.is_empty() {
        "None".to_string()
    } else {
        let names: Vec<String> = resolved_mounts
            .iter()
            .take(3)
            .map(|m| {
                let seg = m
                    .container_path
                    .strip_prefix("/workspace/")
                    .unwrap_or(&m.container_path);
                if m.read_only {
                    format!("{seg} [ro]")
                } else {
                    seg.to_string()
                }
            })
            .collect();
        let more = if resolved_mounts.len() > 3 {
            format!(" +{} more", resolved_mounts.len() - 3)
        } else {
            String::new()
        };
        format!(
            "+{} extra ({}{more})",
            resolved_mounts.len(),
            names.join(", ")
        )
    };

    let mut setup_lines = vec![Line::from(vec![
        Span::styled("  Workspace : ", Style::default().fg(Color::Cyan)),
        Span::styled(
            ws_display,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "   [w] Open / Create Folder",
            Style::default().fg(Color::DarkGray),
        ),
    ])];
    if show_mounts_row {
        setup_lines.push(Line::from(vec![
            Span::styled("  Mounts    : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                mounts_summary,
                if resolved_mounts.is_empty() {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                },
            ),
            Span::styled(
                if resolved_mounts.is_empty() {
                    "   [m] Add Extra Dirs"
                } else {
                    "   [m] Manage Mounts"
                },
                Style::default().fg(Color::DarkGray),
            ),
        ]));
    }
    setup_lines.extend([
        Line::from(vec![
            Span::styled("  Profile   : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                app.active_profile.clone(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            if app.active_profile_hooks_installed {
                Span::styled(" [Hooks]", Style::default().fg(Color::Green))
            } else {
                Span::styled(" [No Hooks]", Style::default().fg(Color::DarkGray))
            },
            Span::styled(
                "   [p] Choose / New Profile",
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        {
            let mut session_spans = vec![Span::styled(
                "  Session   : ",
                Style::default().fg(Color::Cyan),
            )];
            for mode in SessionStartMode::ALL {
                let active = app.options.launch_session_mode == mode;
                let pill = if active {
                    format!(" [{}] ", mode.short_label())
                } else {
                    format!("  {}  ", mode.short_label())
                };
                let style = if active {
                    let bg = match mode {
                        SessionStartMode::New => Color::Green,
                        SessionStartMode::ContinueRecent => Color::Yellow,
                    };
                    Style::default()
                        .fg(Color::Black)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                session_spans.push(Span::styled(pill, style));
                session_spans.push(Span::raw(" "));
            }
            session_spans.push(Span::styled(
                "  [c / ← / →] Switch",
                Style::default().fg(Color::DarkGray),
            ));
            Line::from(session_spans)
        },
        {
            let mut opt_spans = vec![
                Span::styled("  Options   : ", Style::default().fg(Color::Cyan)),
                Span::raw("SSH Agent: "),
                if app.ssh_enabled {
                    Span::styled("[On]", Style::default().fg(Color::Green))
                } else {
                    Span::styled("[Off]", Style::default().fg(Color::DarkGray))
                },
                Span::styled(" (s)  ·  ", Style::default().fg(Color::DarkGray)),
                Span::raw("AI Hooks: "),
                if app.active_profile_hooks_installed {
                    Span::styled(
                        format!(
                            "[Active {}/{}]",
                            app.hooks_enabled_count(),
                            app.profiles.len().max(1)
                        ),
                        Style::default().fg(Color::Green),
                    )
                } else {
                    Span::styled(
                        format!(
                            "[Off {}/{}]",
                            app.hooks_enabled_count(),
                            app.profiles.len().max(1)
                        ),
                        Style::default().fg(Color::Yellow),
                    )
                },
                Span::styled(" (h)", Style::default().fg(Color::DarkGray)),
            ];
            if !show_mounts_row {
                opt_spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
                opt_spans.push(Span::raw("Mounts: "));
                opt_spans.push(Span::styled(
                    format!("[+{}]", resolved_mounts.len()),
                    if resolved_mounts.is_empty() {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default().fg(Color::Green)
                    },
                ));
                opt_spans.push(Span::styled(" (m)", Style::default().fg(Color::DarkGray)));
            }
            opt_spans.push(Span::styled(
                format!("  ·  {ws_sess_text}"),
                Style::default().fg(Color::DarkGray),
            ));
            Line::from(opt_spans)
        },
    ]);

    let setup_panel = Paragraph::new(setup_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Blue))
            .title(" Project Setup "),
    );
    frame.render_widget(setup_panel, sections[0]);

    // Bottom: Left (Launch AI Tool) + Right (Docker Images & Running Containers)
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(sections[1]);

    let spinner = app.spinner_char();
    let items: Vec<ListItem> = app
        .launch_items()
        .into_iter()
        .map(|it| match it.action {
            LaunchAction::Launch(tool) => {
                let badge = match app.tool_image_built(tool) {
                    Some(true) => Span::styled("  [Built]", Style::default().fg(Color::Green)),
                    Some(false) => Span::styled("  [Not Built]", Style::default().fg(Color::Red)),
                    None => Span::styled(
                        format!("  [{spinner} Checking...]"),
                        Style::default().fg(Color::DarkGray),
                    ),
                };
                ListItem::new(Line::from(vec![
                    Span::raw(format!("  {}", it.label)),
                    badge,
                ]))
            }
            LaunchAction::SelectWorkspace
            | LaunchAction::ManageMounts
            | LaunchAction::SelectProfile
            | LaunchAction::BuildImages => ListItem::new(Line::from(Span::styled(
                format!("  {}", it.label),
                Style::default().fg(Color::Cyan),
            ))),
            LaunchAction::OpenSessions => ListItem::new(Line::from(format!("  {}", it.label))),
        })
        .collect();

    let mut list_state = ListState::default();
    list_state.select(Some(app.launch_selected));

    let mode_title = match app.options.launch_session_mode {
        SessionStartMode::New => " Launch AI Tool — New Session ('c' switch) ",
        SessionStartMode::ContinueRecent => " Launch AI Tool — Continue Recent ('c' switch) ",
    };
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(mode_title))
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");

    frame.render_stateful_widget(list, cols[0], &mut list_state);

    // Right: split between Docker Images and Running Containers
    let images_box_height = if cols[1].width < 46 { 10 } else { 6 };
    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(images_box_height), Constraint::Min(6)])
        .split(cols[1]);

    let status_spans = |status: Option<&ImageStatus>| -> Vec<Span<'static>> {
        match status {
            Some(s) if s.built => {
                let mut spans = vec![Span::styled("Built", Style::default().fg(Color::Green))];
                let detail = format_image_built_detail(s);
                if !detail.is_empty() {
                    spans.push(Span::styled(detail, Style::default().fg(Color::DarkGray)));
                }
                spans
            }
            Some(_) => vec![Span::styled("Not Built", Style::default().fg(Color::Red))],
            None => vec![Span::styled(
                format!("{spinner} Checking..."),
                Style::default().fg(Color::DarkGray),
            )],
        }
    };

    let make_image_line = |label: &'static str, tool: Tool| {
        let mut spans = vec![Span::raw(label)];
        spans.extend(status_spans(app.tool_image_status(tool)));
        Line::from(spans)
    };

    let image_lines = vec![
        make_image_line("  Claude Code  : ", Tool::Claude),
        make_image_line("  Antigravity  : ", Tool::Antigravity),
        make_image_line("  OpenAI Codex : ", Tool::Codex),
        make_image_line("  OpenCode     : ", Tool::OpenCode),
    ];

    let images_panel = Paragraph::new(image_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Docker Images — 'b' build "),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(images_panel, right_rows[0]);

    // Running containers panel
    let container_items: Vec<ListItem> =
        if !app.initial_load_done && app.running_containers.is_empty() {
            vec![ListItem::new(Span::styled(
                format!("  {spinner} Checking running containers..."),
                Style::default().fg(Color::DarkGray),
            ))]
        } else if app.running_containers.is_empty() {
            vec![ListItem::new(Span::styled(
                "  No AI containers currently running.",
                Style::default().fg(Color::DarkGray),
            ))]
        } else {
            app.running_containers
                .iter()
                .map(|c| {
                    let tool = c.tool.as_deref().unwrap_or(&c.image);
                    let ws = c.workspace_name.as_deref().unwrap_or("-");
                    let prof = c.profile.as_deref().unwrap_or("-");
                    ListItem::new(Line::from(vec![
                        Span::styled("  ● ", Style::default().fg(Color::Green)),
                        Span::styled(
                            format!("{tool} "),
                            Style::default().add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(format!("{ws} ({prof}) — {}", c.status)),
                    ]))
                })
                .collect()
        };

    let containers_panel =
        List::new(container_items).block(Block::default().borders(Borders::ALL).title(format!(
            " Running Containers ({}) ",
            app.running_containers.len()
        )));
    frame.render_widget(containers_panel, right_rows[1]);
}

fn render_sessions_tab(frame: &mut Frame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(area);

    let sessions = app.filtered_sessions();
    let session_rows = app.session_rows();
    let is_grouped = app.session_group_by != SessionGroupBy::Flat;
    let grouped_by_ws = app.session_group_by == SessionGroupBy::Workspace;

    let (search_area, list_area) =
        if app.session_search_active || !app.session_search_query.is_empty() {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(rows[0]);
            (Some(split[0]), split[1])
        } else {
            (None, rows[0])
        };

    if let Some(s_area) = search_area {
        render_search_bar(
            frame,
            s_area,
            "Search Sessions (title, id, prompt, branch, workspace, profile, tool)",
            &app.session_search_query,
            app.session_search_active,
            sessions.len(),
            app.all_sessions.len(),
        );
    }

    let list_items: Vec<ListItem> = session_rows
        .iter()
        .map(|row| match row {
            SessionRow::GroupHeader {
                title,
                count,
                live_count,
                perm_count,
                missing_host,
                collapsed,
                ..
            } => {
                let arrow = if *collapsed { "▸ " } else { "▾ " };
                let title_style = if *missing_host {
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                };
                let mut spans = vec![
                    Span::styled(arrow, Style::default().fg(Color::Yellow)),
                    Span::styled(title.clone(), title_style),
                ];
                if *missing_host {
                    spans.push(Span::styled(
                        " (missing host dir)",
                        Style::default().fg(Color::Red),
                    ));
                }
                let sess_word = if *count == 1 { "session" } else { "sessions" };
                let live_part = if *live_count > 0 {
                    format!(" · {live_count} live")
                } else {
                    String::new()
                };
                spans.push(Span::styled(
                    format!("  ({count} {sess_word}{live_part})"),
                    if *live_count > 0 {
                        Style::default().fg(Color::Green)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    },
                ));
                if *perm_count > 0 {
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(
                        format!("[{perm_count} PERM!]"),
                        Style::default()
                            .fg(Color::White)
                            .bg(Color::Red)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                ListItem::new(Line::from(spans))
            }
            SessionRow::Session(s) => {
                let indent1 = if is_grouped { "  " } else { "" };
                let indent2 = if is_grouped { "     " } else { "   " };

                let live_span = if s.is_live() {
                    Span::styled("● ", Style::default().fg(Color::Green))
                } else {
                    Span::styled("○ ", Style::default().fg(Color::DarkGray))
                };

                let state_style = match &s.state {
                    SessionState::WaitingPermission { .. } => Style::default()
                        .fg(Color::White)
                        .bg(Color::Red)
                        .add_modifier(Modifier::BOLD),
                    SessionState::RunningTool { .. } => Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                    SessionState::Thinking => Style::default().fg(Color::Cyan),
                    SessionState::WaitingForInput => Style::default().fg(Color::Green),
                    SessionState::Idle | SessionState::Ended => {
                        Style::default().fg(Color::DarkGray)
                    }
                };

                let tool_color = match s.tool {
                    SessionTool::Claude => Color::Magenta,
                    SessionTool::Codex => Color::Green,
                    SessionTool::OpenCode => Color::Blue,
                    SessionTool::Antigravity => Color::Yellow,
                };
                let tool_span = Span::styled(
                    format!("[{}]", s.tool.badge()),
                    Style::default().fg(tool_color).add_modifier(Modifier::BOLD),
                );

                let state_span = Span::styled(format!("[{}]", s.state.short_label()), state_style);
                let branch = s.git_branch.as_deref().unwrap_or("-");
                let updated = format_relative_time(s.updated_at);

                let mut line1_spans = vec![
                    Span::raw(indent1),
                    live_span,
                    tool_span,
                    Span::raw(" "),
                    state_span,
                ];
                if !grouped_by_ws {
                    let full_workspace = s.display_workspace_full(&app.store);
                    let ws_style = if s.has_missing_host_dir() {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    };
                    line1_spans.push(Span::raw(" "));
                    line1_spans.push(Span::styled(full_workspace, ws_style));
                    if s.has_missing_host_dir() {
                        line1_spans.push(Span::styled(
                            " (missing host dir)",
                            Style::default().fg(Color::Red),
                        ));
                    }
                }
                line1_spans.push(Span::styled(
                    format!(
                        "  ({} · {} · {} tok · {})",
                        s.profile,
                        branch,
                        s.tokens.format_compact(),
                        updated
                    ),
                    Style::default().fg(Color::DarkGray),
                ));
                let line1 = Line::from(line1_spans);

                let session_name = s.display_session_name();
                let name_style = if s.custom_title.is_some() {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Cyan)
                };

                let prompt_preview = s.title();
                let mut line2_spans = vec![
                    Span::raw(indent2),
                    Span::styled(session_name.clone(), name_style),
                ];
                if prompt_preview != session_name {
                    line2_spans.push(Span::styled("  —  ", Style::default().fg(Color::DarkGray)));
                    line2_spans.push(Span::styled(
                        prompt_preview.to_string(),
                        Style::default().fg(Color::Gray),
                    ));
                }
                let line2 = Line::from(line2_spans);

                ListItem::new(vec![line1, line2])
            }
        })
        .collect();

    let mut list_state = ListState::default();
    if !session_rows.is_empty() {
        list_state.select(Some(app.sessions_selected.min(session_rows.len() - 1)));
    }

    let filter_label = match app.session_filter {
        SessionFilter::ActiveWorkspace => {
            let folder = app
                .active_workspace
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("workspace");
            format!("Workspace ({folder})")
        }
        other => other.label().to_string(),
    };

    let scope_part = match &app.session_project_scope {
        Some(sc) => {
            let short = sc
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or(&sc.display_name);
            format!("Project: {short} | ")
        }
        None => String::new(),
    };

    let title = format!(
        " Tracked AI Sessions [{scope_part}Group: {} | Filter: {} | Tool: {}] ({} shown / {} total) ",
        app.session_group_by.label(),
        filter_label,
        SessionTool::filter_label(app.tool_filter),
        sessions.len(),
        app.all_sessions.len()
    );

    let list = List::new(list_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(if app.session_project_scope.is_some() {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default()
                })
                .title(title),
        )
        .highlight_style(Style::default().bg(Color::DarkGray))
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(list, list_area, &mut list_state);

    // Bottom: Selected Session Inspector or Group Summary
    match session_rows.get(app.sessions_selected) {
        Some(SessionRow::Session(sess)) => {
            let inspector_cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
                .split(rows[1]);

            let ws_host = sess.display_workspace_full(&app.store);

            let container_line = match &sess.live_container {
                Some(c) => format!("{} ({}, {} — Enter to attach)", c.id, c.name, c.status),
                None if sess.has_missing_host_dir() => {
                    "None (historical — missing host dir; Enter to resume in another dir)"
                        .to_string()
                }
                None => {
                    "None (historical — press Enter to resume, 'w' for another dir)".to_string()
                }
            };

            let source_label = sess.state_source.long_label();

            let name_label = match (&sess.custom_title, &sess.slug) {
                (Some(custom), Some(slug)) => format!("{custom} (slug: {slug})"),
                (Some(custom), None) => custom.clone(),
                (None, Some(slug)) => format!("{slug} (auto)"),
                (None, None) => "(unnamed)".to_string(),
            };

            let mut workspace_spans = vec![
                Span::styled("Workspace  : ", Style::default().fg(Color::Cyan)),
                Span::raw(ws_host),
            ];
            if sess.has_missing_host_dir() {
                workspace_spans.push(Span::styled(
                    " (missing host dir)",
                    Style::default().fg(Color::Red),
                ));
            }

            let mut tracking_spans = vec![
                Span::styled("Tracking   : ", Style::default().fg(Color::Cyan)),
                Span::raw(source_label),
            ];
            if sess.tool == SessionTool::Claude {
                if app.profile_has_hooks(&sess.profile) {
                    tracking_spans.push(Span::styled(
                        format!("  [hooks on for '{}']", sess.profile),
                        Style::default().fg(Color::Green),
                    ));
                } else {
                    tracking_spans.push(Span::styled(
                        format!("  (hooks off for '{}' — press 'h')", sess.profile),
                        Style::default().fg(Color::Yellow),
                    ));
                }
            }

            let mut meta_lines = vec![
                Line::from(vec![
                    Span::styled("Tool       : ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        sess.tool.display_name(),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Name       : ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        name_label,
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Session ID : ", Style::default().fg(Color::Cyan)),
                    Span::raw(sess.session_id.clone()),
                ]),
                Line::from(workspace_spans),
                {
                    let extra_list: Vec<String> = if let Some(ctr) = &sess.live_container {
                        ctr.extra_mounts
                            .iter()
                            .map(|m| {
                                let name = m
                                    .container_path
                                    .strip_prefix("/workspace/")
                                    .unwrap_or(&m.container_path);
                                if m.read_only {
                                    format!("{name} (ro)")
                                } else {
                                    format!("{name} (rw)")
                                }
                            })
                            .collect()
                    } else if let Some(ws) = &sess.host_workspace {
                        let primary_name = sess
                            .container_workspace_mount_name()
                            .unwrap_or_else(|| app.store.unique_workspace_name(ws));
                        let saved = app.store.get_project_extra_mounts(ws);
                        resolve_extra_mounts(&app.store, ws, &primary_name, &saved)
                            .into_iter()
                            .map(|m| {
                                let name = m
                                    .container_path
                                    .strip_prefix("/workspace/")
                                    .unwrap_or(&m.container_path);
                                if m.read_only {
                                    format!("{name} (ro)")
                                } else {
                                    format!("{name} (rw)")
                                }
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if extra_list.is_empty() {
                        Line::from(vec![
                            Span::styled("Extra Dirs : ", Style::default().fg(Color::Cyan)),
                            Span::styled(
                                "None  (press 'm' to add)",
                                Style::default().fg(Color::DarkGray),
                            ),
                        ])
                    } else {
                        Line::from(vec![
                            Span::styled("Extra Dirs : ", Style::default().fg(Color::Cyan)),
                            Span::styled(extra_list.join(", "), Style::default().fg(Color::Green)),
                            Span::styled("  ('m' manage)", Style::default().fg(Color::DarkGray)),
                        ])
                    }
                },
                Line::from(vec![
                    Span::styled("Container  : ", Style::default().fg(Color::Cyan)),
                    Span::raw(container_line),
                ]),
                Line::from(tracking_spans),
                Line::from(vec![
                    Span::styled("Tokens     : ", Style::default().fg(Color::Cyan)),
                    Span::raw(format!(
                        "in={} out={} cache_read={} (msgs: {})",
                        sess.tokens.input_tokens,
                        sess.tokens.output_tokens,
                        sess.tokens.cache_read_tokens,
                        sess.message_count
                    )),
                ]),
            ];

            if let SessionState::WaitingPermission { tool, message } = &sess.state {
                meta_lines.push(Line::from(vec![
                    Span::styled(
                        "PERMISSION : ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "{} {}",
                            tool.as_deref().unwrap_or("Action"),
                            message.as_deref().unwrap_or("awaiting approval")
                        ),
                        Style::default().fg(Color::Yellow),
                    ),
                ]));
            }

            let meta_panel = Paragraph::new(meta_lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Session Details "),
                )
                .wrap(Wrap { trim: true });
            frame.render_widget(meta_panel, inspector_cols[0]);

            let turn_lines: Vec<Line> = if sess.recent_turns.is_empty() {
                vec![Line::from(Span::styled(
                    "No messages recorded yet.",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else {
                sess.recent_turns
                    .iter()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(|t| {
                        let (tag, color) = match t.role.as_str() {
                            "user" => ("[USER] ".to_string(), Color::Green),
                            "tool" => ("[TOOL] ".to_string(), Color::Yellow),
                            _ => (format!("[{}] ", sess.tool.badge()), Color::Cyan),
                        };
                        Line::from(vec![
                            Span::styled(
                                tag,
                                Style::default().fg(color).add_modifier(Modifier::BOLD),
                            ),
                            Span::raw(t.text.clone()),
                        ])
                    })
                    .collect()
            };

            let turns_panel = Paragraph::new(turn_lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Recent Activity "),
                )
                .wrap(Wrap { trim: true });
            frame.render_widget(turns_panel, inspector_cols[1]);
        }
        Some(SessionRow::GroupHeader {
            title,
            count,
            live_count,
            perm_count,
            missing_host,
            collapsed,
            total_tokens,
            tools,
            ..
        }) => {
            let tools_summary = tools
                .iter()
                .map(|(t, c)| format!("{} ({c})", t.display_name()))
                .collect::<Vec<_>>()
                .join(", ");

            let mut summary_lines = vec![
                Line::from(vec![
                    Span::styled(
                        format!("{:<10} : ", app.session_group_by.label()),
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(
                        title.clone(),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ),
                    if *missing_host {
                        Span::styled("  (missing host dir)", Style::default().fg(Color::Red))
                    } else {
                        Span::raw("")
                    },
                ]),
                Line::from(vec![
                    Span::styled("Sessions   : ", Style::default().fg(Color::Cyan)),
                    Span::raw(format!(
                        "{count} total · {live_count} live · {} tok combined",
                        format_tokens_compact(*total_tokens)
                    )),
                ]),
                Line::from(vec![
                    Span::styled("Tools      : ", Style::default().fg(Color::Cyan)),
                    Span::raw(if tools_summary.is_empty() {
                        "-".to_string()
                    } else {
                        tools_summary
                    }),
                ]),
                Line::from(vec![
                    Span::styled("State      : ", Style::default().fg(Color::Cyan)),
                    Span::raw(if *collapsed { "Collapsed" } else { "Expanded" }),
                ]),
            ];

            if *perm_count > 0 {
                summary_lines.push(Line::from(vec![
                    Span::styled(
                        "ATTENTION  : ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{perm_count} session(s) awaiting permission approval"),
                        Style::default().fg(Color::Yellow),
                    ),
                ]));
            }

            summary_lines.push(Line::from(""));
            summary_lines.push(Line::from(Span::styled(
                "Enter/Space/←/→: Toggle collapse  |  z: Fold/unfold all  |  g: Change grouping  |  ↓: Select session",
                Style::default().fg(Color::DarkGray),
            )));

            let group_panel = Paragraph::new(summary_lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Group Summary "),
                )
                .wrap(Wrap { trim: true });
            frame.render_widget(group_panel, rows[1]);
        }
        None => {
            let empty_text = if !app.initial_load_done {
                "Loading AI sessions and running Docker containers...".to_string()
            } else if !app.session_search_query.is_empty() || app.session_project_scope.is_some() {
                "No AI sessions match the active project scope / search / filters.\n\
                 Press Esc or 'p' to clear project scope, '/' to edit search, or 'f'/'t' to change filters."
                    .to_string()
            } else {
                "No AI sessions found matching these filters.\n\
                 Launch a tool from Tab 1, or press 'f' / 't' to cycle filters."
                    .to_string()
            };
            let empty = Paragraph::new(empty_text)
                .style(Style::default().fg(Color::DarkGray))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Session Details "),
                );
            frame.render_widget(empty, rows[1]);
        }
    }
}

fn render_search_bar(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    query: &str,
    active: bool,
    match_count: usize,
    total_count: usize,
) {
    let cursor = if active { "_" } else { "" };
    let mode_tag = if active {
        "TYPING · ↑/↓: Select · Enter: Lock · Esc: Clear"
    } else {
        "LOCKED · /: Edit · Esc: Clear"
    };
    let line = Line::from(vec![
        Span::styled(
            "/ ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{query}{cursor}"),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    let widget = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(if active {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::Cyan)
            })
            .title(format!(
                " {label} ({match_count}/{total_count}) [{mode_tag}] "
            )),
    );
    frame.render_widget(widget, area);
}

fn render_workspaces_tab(frame: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(area);

    let recents_focused = app.workspace_pane == WorkspacePane::Recents;

    let filtered_recents = app.filtered_recents();
    let recent_rows = app.recent_rows();
    let recent_is_grouped = app.recent_group_by != RecentGroupBy::Flat;
    let recent_by_profile = app.recent_group_by == RecentGroupBy::Profile;
    let recent_by_parent = app.recent_group_by == RecentGroupBy::ParentDir;

    let (search_area, recents_area) =
        if app.recent_search_active || !app.recent_search_query.is_empty() {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(cols[0]);
            (Some(split[0]), split[1])
        } else {
            (None, cols[0])
        };

    if let Some(s_area) = search_area {
        render_search_bar(
            frame,
            s_area,
            "Search Projects (path, profile, tool)",
            &app.recent_search_query,
            app.recent_search_active,
            filtered_recents.len(),
            app.recents.len(),
        );
    }

    let recent_items: Vec<ListItem> = if recent_rows.is_empty() {
        let msg = if app.recents.is_empty() {
            "  No recent projects recorded yet."
        } else {
            "  No recent projects match your search (press Esc to clear)."
        };
        vec![ListItem::new(Span::styled(
            msg,
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        recent_rows
            .iter()
            .map(|row| match row {
                RecentRow::GroupHeader {
                    title,
                    count,
                    is_active_profile,
                    has_hooks,
                    collapsed,
                    ..
                } => {
                    let arrow = if *collapsed { "▸ " } else { "▾ " };
                    let mut spans = vec![
                        Span::styled(arrow, Style::default().fg(Color::Yellow)),
                        Span::styled(
                            title.clone(),
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if let Some(installed) = has_hooks {
                        if *installed {
                            spans.push(Span::styled(" [Hooks]", Style::default().fg(Color::Green)));
                        } else {
                            spans.push(Span::styled(
                                " [No Hooks]",
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                    }
                    let meta = if *is_active_profile {
                        format!(" (Active · {count})")
                    } else {
                        format!(" ({count})")
                    };
                    spans.push(Span::styled(
                        meta,
                        if *is_active_profile {
                            Style::default().fg(Color::Yellow)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        },
                    ));
                    ListItem::new(Line::from(spans))
                }
                RecentRow::Project(p) => {
                    let indent = if recent_is_grouped { "    " } else { "  " };
                    let active = if p.path == app.active_workspace {
                        " (Active)"
                    } else {
                        ""
                    };
                    let ssh = if p.ssh_agent_enabled { " [SSH]" } else { "" };
                    let mounts_badge = if p.extra_mounts.is_empty() {
                        String::new()
                    } else if p.extra_mounts.len() == 1 {
                        " [+1 dir]".to_string()
                    } else {
                        format!(" [+{} dirs]", p.extra_mounts.len())
                    };
                    let tool = p
                        .last_tool
                        .as_deref()
                        .map(|t| format!(" ({t})"))
                        .unwrap_or_default();
                    let display = if recent_by_parent {
                        p.path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| app.store.format_display_path(&p.path))
                    } else {
                        app.store.format_display_path(&p.path)
                    };
                    let profile_part = if recent_by_profile {
                        String::new()
                    } else {
                        format!(" [{}]", p.profile)
                    };
                    let (sess_total, sess_live) = app.project_session_counts(&p.path);
                    let mut spans = vec![Span::raw(format!(
                        "{indent}{display}{profile_part}{tool}{ssh}{mounts_badge}{active}"
                    ))];
                    if sess_total > 0 {
                        let sess_text = if sess_live > 0 {
                            format!(" · {sess_total} sess · {sess_live} live")
                        } else {
                            format!(" · {sess_total} sess")
                        };
                        let sess_style = if sess_live > 0 {
                            Style::default()
                                .fg(Color::Green)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        spans.push(Span::styled(sess_text, sess_style));
                    }
                    ListItem::new(Line::from(spans))
                }
            })
            .collect()
    };

    let mut recents_state = ListState::default();
    if !recent_rows.is_empty() {
        recents_state.select(Some(app.recents_selected.min(recent_rows.len() - 1)));
    }

    let recents_title = if filtered_recents.len() == app.recents.len() {
        format!(
            " Recent Projects ({}) [Group: {}] ",
            app.recents.len(),
            app.recent_group_by.label()
        )
    } else {
        format!(
            " Recent Projects ({} / {}) [Group: {}] ",
            filtered_recents.len(),
            app.recents.len(),
            app.recent_group_by.label()
        )
    };

    let recents_list = List::new(recent_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(if recents_focused {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default().fg(Color::DarkGray)
                })
                .title(recents_title),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    frame.render_stateful_widget(recents_list, recents_area, &mut recents_state);

    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(cols[1]);

    let profile_items: Vec<ListItem> = app
        .profiles
        .iter()
        .map(|name| {
            let mut spans = vec![Span::raw(format!("  {name}"))];
            if app.profile_has_hooks(name) {
                spans.push(Span::styled(" [Hooks]", Style::default().fg(Color::Green)));
            } else {
                spans.push(Span::styled(
                    " [No Hooks]",
                    Style::default().fg(Color::DarkGray),
                ));
            }
            if name == &app.active_profile {
                spans.push(Span::styled(
                    " (Active)",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let mut profiles_state = ListState::default();
    if !app.profiles.is_empty() {
        profiles_state.select(Some(app.profiles_selected));
    }

    let profiles_list = List::new(profile_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(if !recents_focused {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default().fg(Color::DarkGray)
                })
                .title(format!(
                    " Profiles ({}) — 'n' new, 'H' hooks ",
                    app.profiles.len()
                )),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    frame.render_stateful_widget(profiles_list, right_rows[0], &mut profiles_state);

    render_project_sessions_preview(frame, app, right_rows[1], &recent_rows);
}

fn render_project_sessions_preview(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    recent_rows: &[RecentRow<'_>],
) {
    match recent_rows.get(app.recents_selected) {
        Some(RecentRow::Project(proj)) => {
            let folder = proj
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("project");
            let sessions = app.sessions_for_project(&proj.path);
            let live_count = sessions.iter().filter(|s| s.is_live()).count();
            let title = format!(
                " Sessions: {folder} ({} total, {live_count} live) ",
                sessions.len()
            );

            let max_preview = area.height.saturating_sub(4) as usize;
            let mut lines: Vec<Line> = if sessions.is_empty() {
                vec![Line::from(Span::styled(
                    "No AI sessions recorded for this project yet.",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else {
                sessions
                    .iter()
                    .take(max_preview.max(1))
                    .map(|s| {
                        let dot = if s.is_live() { "● " } else { "○ " };
                        let dot_color = if s.is_live() {
                            Color::Green
                        } else {
                            Color::DarkGray
                        };
                        let name = s.display_session_name();
                        let age = format_relative_time(s.updated_at);
                        let state = s.state.short_label();
                        Line::from(vec![
                            Span::styled(dot, Style::default().fg(dot_color)),
                            Span::styled(
                                format!("[{}] ", s.tool.badge()),
                                Style::default()
                                    .fg(Color::Cyan)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("[{state}] "),
                                Style::default().fg(if s.is_live() {
                                    Color::Yellow
                                } else {
                                    Color::DarkGray
                                }),
                            ),
                            Span::styled(name, Style::default().fg(Color::White)),
                            Span::styled(format!(" · {age}"), Style::default().fg(Color::DarkGray)),
                        ])
                    })
                    .collect()
            };

            if sessions.len() > max_preview.max(1) {
                lines.push(Line::from(Span::styled(
                    format!("... and {} more", sessions.len() - max_preview.max(1)),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Press 's' to open & inspect in Tab 2",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));

            let panel = Paragraph::new(lines)
                .block(Block::default().borders(Borders::ALL).title(title))
                .wrap(Wrap { trim: true });
            frame.render_widget(panel, area);
        }
        _ => {
            let empty = Paragraph::new(
                "Highlight a project on the left to preview its AI sessions.\n\
                 Press 's' to open all sessions for that project in Tab 2, or '/' to search projects.",
            )
            .style(Style::default().fg(Color::DarkGray))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Project Sessions "),
            )
            .wrap(Wrap { trim: true });
            frame.render_widget(empty, area);
        }
    }
}

fn render_footer(frame: &mut Frame, app: &App, area: Rect) {
    let footer_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);
    let extra_count = app.manager_extra_mounts_count();
    let mounts_badge_text = if extra_count == 0 {
        String::new()
    } else if extra_count == 1 {
        " [+1 DIR]".to_string()
    } else {
        format!(" [+{extra_count} DIRS]")
    };
    let right_badge_w = (12 + mounts_badge_text.chars().count()) as u16;
    let help_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(right_badge_w)])
        .split(footer_rows[1]);
    let avail_w = help_cols[0].width as usize;

    let search_active = app.is_search_input_active();
    let has_active_filter = match app.tab {
        Tab::Sessions => {
            app.session_project_scope.is_some() || !app.session_search_query.is_empty()
        }
        Tab::Workspaces => !app.recent_search_query.is_empty(),
        _ => false,
    };
    let (pinned_left, optional, pinned_right) = manager_footer_hints(
        app.tab,
        search_active,
        has_active_filter,
        app.terminals.len(),
        app.mouse_capture_enabled,
    );

    let fitted = fit_footer_segments(&pinned_left, &optional, &pinned_right, " | ", avail_w);
    let mut help_spans: Vec<Span<'static>> = Vec::with_capacity(fitted.len() * 2);
    for (idx, seg) in fitted.into_iter().enumerate() {
        if idx > 0 {
            help_spans.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
        }
        let style = if seg == "[SEL MODE]" {
            Style::default()
                .fg(Color::White)
                .bg(Color::Magenta)
                .add_modifier(Modifier::BOLD)
        } else if seg.ends_with(": Help") {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Cyan)
        };
        help_spans.push(Span::styled(seg, style));
    }

    let bg_build_span: Option<Span<'static>> =
        app.active_build.as_ref().filter(|b| !b.visible).map(|b| {
            if b.is_running() {
                Span::styled(
                    format!(
                        "  [{} BUILDING {} ({}/{}) — 'b' log]",
                        app.spinner_char(),
                        b.current_tool.image_name(),
                        b.current_index + 1,
                        b.targets.len()
                    ),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                let ok = b
                    .finished
                    .as_ref()
                    .is_some_and(|o| !o.cancelled && o.failed.is_empty());
                Span::styled(
                    if ok {
                        "  [BUILD DONE — 'b' log]".to_string()
                    } else {
                        "  [BUILD FINISHED — 'b' log]".to_string()
                    },
                    Style::default()
                        .fg(Color::Black)
                        .bg(if ok { Color::Green } else { Color::Red })
                        .add_modifier(Modifier::BOLD),
                )
            }
        });

    let mut status_spans = match &app.status_message {
        Some(msg) => {
            let mut spans = vec![Span::styled(
                msg.clone(),
                Style::default().fg(Color::Yellow),
            )];
            if app.is_refreshing {
                spans.push(Span::styled(
                    "  (refreshing...)",
                    Style::default().fg(Color::DarkGray),
                ));
            }
            spans
        }
        None => {
            let text = if !app.initial_load_done {
                format!(
                    "{} Loading Docker images, containers & AI sessions...",
                    app.spinner_char()
                )
            } else if app.is_refreshing {
                "Auto-refreshing in background (1.5s) · syncing...".to_string()
            } else {
                "Auto-refreshing in background (1.5s)".to_string()
            };
            vec![Span::styled(text, Style::default().fg(Color::DarkGray))]
        }
    };
    if let Some(bg_span) = bg_build_span {
        status_spans.push(bg_span);
    }
    let status_line = Line::from(status_spans);
    let ssh_on = app.manager_ssh_enabled();
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    if !mounts_badge_text.is_empty() {
        right_spans.push(Span::styled(
            mounts_badge_text,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }
    right_spans.push(if ssh_on {
        Span::styled(
            " [SSH: ON] ",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(" [SSH: OFF] ", Style::default().fg(Color::DarkGray))
    });

    frame.render_widget(Paragraph::new(status_line), footer_rows[0]);
    frame.render_widget(Paragraph::new(Line::from(help_spans)), help_cols[0]);
    frame.render_widget(
        Paragraph::new(Line::from(right_spans)).alignment(ratatui::layout::Alignment::Right),
        help_cols[1],
    );
}

fn render_empty_terminal_tab(frame: &mut Frame, area: Rect) {
    let text = vec![
        Line::from(""),
        Line::from(Span::styled(
            "No embedded terminal tabs are open.",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("• Launch any AI tool from Tab 1 (`1: Launch`) to open it directly here."),
        Line::from("• Or press `a` on any live container in Tab 2 (`2: AI Sessions`) to attach."),
        Line::from(""),
        Line::from(Span::styled(
            "Tip: Inside the terminal tab, press F12 or Ctrl+\\ anytime to jump back to the Manager tabs without stopping your container.",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let panel = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" 4: Embedded AI Terminal "),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(panel, area);
}

struct TerminalLiveBadge {
    dot: &'static str,
    detail_label: String,
    color: Color,
    is_perm: bool,
}

fn terminal_live_badge(app: &App, term: &EmbeddedTerminal) -> TerminalLiveBadge {
    if term.is_exited() {
        let detail = term
            .exit_code
            .map(|c| format!("EXIT {c}"))
            .unwrap_or_else(|| "EXIT".to_string());
        return TerminalLiveBadge {
            dot: "×",
            detail_label: detail,
            color: Color::DarkGray,
            is_perm: false,
        };
    }

    match app.session_for_terminal(term).map(|s| &s.state) {
        Some(st @ SessionState::WaitingPermission { .. }) => TerminalLiveBadge {
            dot: "!",
            detail_label: st.short_label(),
            color: Color::Red,
            is_perm: true,
        },
        Some(st @ SessionState::RunningTool { .. }) => TerminalLiveBadge {
            dot: "●",
            detail_label: st.short_label(),
            color: Color::Yellow,
            is_perm: false,
        },
        Some(st @ SessionState::Thinking) => TerminalLiveBadge {
            dot: "●",
            detail_label: st.short_label(),
            color: Color::Cyan,
            is_perm: false,
        },
        Some(SessionState::WaitingForInput) => TerminalLiveBadge {
            dot: "●",
            detail_label: "READY".to_string(),
            color: Color::Green,
            is_perm: false,
        },
        Some(SessionState::Idle) | None => TerminalLiveBadge {
            dot: "●",
            detail_label: "LIVE".to_string(),
            color: Color::Gray,
            is_perm: false,
        },
        Some(SessionState::Ended) => TerminalLiveBadge {
            dot: "●",
            detail_label: "ENDED".to_string(),
            color: Color::DarkGray,
            is_perm: false,
        },
    }
}

struct TerminalTabChip {
    is_active: bool,
    is_perm: bool,
    is_exited: bool,
    badge_color: Color,
    line1_raw: String,
    line2_raw: String,
    line3_raw: String,
    rendered_width: usize,
}

fn fit_cell_text(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let char_count = s.chars().count();
    if char_count <= width {
        let mut out = String::with_capacity(s.len() + (width - char_count));
        out.push_str(s);
        for _ in 0..(width - char_count) {
            out.push(' ');
        }
        out
    } else if width == 1 {
        s.chars().take(1).collect()
    } else {
        let mut out: String = s.chars().take(width - 1).collect();
        out.push('…');
        out
    }
}

fn terminal_tab_dir_name(term: &EmbeddedTerminal) -> String {
    term.workspace_display
        .rsplit(['/', '\\'])
        .find(|p| !p.is_empty())
        .or_else(|| term.label.split_once(':').map(|(_, rhs)| rhs))
        .unwrap_or(&term.label)
        .to_string()
}

fn terminal_tab_meta(app: &App, term: &EmbeddedTerminal) -> (String, String, String) {
    let matched = app.session_for_terminal(term);
    let tool_short = matched
        .map(|s| s.tool.badge().to_ascii_lowercase())
        .unwrap_or_else(|| term.label.split(':').next().unwrap_or("ai").to_string());

    let conv = matched
        .and_then(|s| {
            s.custom_title
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    s.slug
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    s.first_prompt
                        .as_deref()
                        .or(s.last_prompt.as_deref())
                        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
                        .filter(|v| !v.is_empty())
                })
                .or_else(|| {
                    (s.state_source != StateSource::Container)
                        .then(|| s.display_session_name())
                        .filter(|v| !v.is_empty())
                })
        })
        .unwrap_or_else(|| "(new)".to_string());

    (term.profile.clone(), tool_short, conv)
}

fn build_terminal_tab_chips(
    app: &App,
    active_idx: usize,
    avail_width: usize,
) -> (Vec<TerminalTabChip>, bool, bool) {
    let mut chips: Vec<TerminalTabChip> = app
        .terminals
        .iter()
        .enumerate()
        .map(|(i, term)| {
            let badge = terminal_live_badge(app, term);
            let dir_name = terminal_tab_dir_name(term);
            let (profile, tool_short, conv) = terminal_tab_meta(app, term);
            let line1_raw = format!(" {} {}: {} ", badge.dot, i + 1, dir_name);
            let line2_raw = format!("   {conv} ");
            let line3_raw = format!("   [{profile}] / {tool_short} · {} ", badge.detail_label);
            let natural = line1_raw
                .chars()
                .count()
                .max(line2_raw.chars().count())
                .max(line3_raw.chars().count())
                .clamp(20, 36);
            TerminalTabChip {
                is_active: i == active_idx,
                is_perm: badge.is_perm,
                is_exited: term.is_exited(),
                badge_color: badge.color,
                line1_raw,
                line2_raw,
                line3_raw,
                rendered_width: natural,
            }
        })
        .collect();

    if chips.is_empty() || avail_width == 0 {
        return (Vec::new(), false, false);
    }

    let gap = 1usize;
    let total_natural: usize =
        chips.iter().map(|c| c.rendered_width).sum::<usize>() + gap * chips.len().saturating_sub(1);

    if total_natural <= avail_width {
        return (chips, false, false);
    }

    // Try shrinking chips cleanly down to 16 cols so all tabs stay visible together.
    let usable = avail_width.saturating_sub(gap * chips.len().saturating_sub(1));
    let fair_cap = (usable / chips.len()).max(1);
    if fair_cap >= 16 {
        for c in &mut chips {
            c.rendered_width = c.rendered_width.min(fair_cap).max(16);
        }
        return (chips, false, false);
    }

    // Too many tabs to fit side-by-side: show a sliding window anchored around `active_idx`.
    for c in &mut chips {
        c.rendered_width = c.rendered_width.min(24);
    }
    let len = chips.len();
    let active = active_idx.min(len - 1);
    let mut start = active;
    let mut end = active + 1;
    loop {
        let left_arrow = usize::from(start > 0) * 2;
        let right_arrow = usize::from(end < len) * 2;
        let window_w: usize = chips[start..end]
            .iter()
            .map(|c| c.rendered_width)
            .sum::<usize>()
            + gap * (end - start).saturating_sub(1);

        let mut expanded = false;
        if end < len {
            let next_w = chips[end].rendered_width + gap;
            let next_right_arrow = usize::from(end + 1 < len) * 2;
            if left_arrow + window_w + next_w + next_right_arrow <= avail_width {
                end += 1;
                expanded = true;
            }
        }
        if !expanded && start > 0 {
            let prev_w = chips[start - 1].rendered_width + gap;
            let prev_left_arrow = usize::from(start - 1 > 0) * 2;
            if prev_left_arrow + window_w + prev_w + right_arrow <= avail_width {
                start -= 1;
                expanded = true;
            }
        }
        if !expanded {
            break;
        }
    }

    let overflow_left = start > 0;
    let overflow_right = end < len;
    let visible = chips.drain(start..end).collect();
    (visible, overflow_left, overflow_right)
}

fn render_embedded_terminal_workspace(frame: &mut Frame, app: &App, modal_open: bool) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(TAB4_TOP_BAR_HEIGHT), // 2-line terminal tabs bar
            Constraint::Min(4),                      // Full-width PTY viewport
            Constraint::Length(1),                   // Slim bottom hint / exit bar
        ])
        .split(frame.area());

    let active_idx = app
        .active_terminal_idx
        .min(app.terminals.len().saturating_sub(1));

    // Collect right-side live badges (top-right line 1) & active workspace hint (top-right line 2)
    let mut right_line1_spans: Vec<Span> = Vec::new();
    let perm_count = app
        .all_sessions
        .iter()
        .filter(|s| s.is_live() && matches!(s.state, SessionState::WaitingPermission { .. }))
        .count();
    if perm_count > 0 {
        right_line1_spans.push(Span::raw(" "));
        right_line1_spans.push(Span::styled(
            format!(" [{perm_count} PERM!] "),
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if app
        .active_build
        .as_ref()
        .is_some_and(ActiveBuild::is_running)
    {
        right_line1_spans.push(Span::raw(" "));
        right_line1_spans.push(Span::styled(
            format!(" [{} BUILD] ", app.spinner_char()),
            Style::default().fg(Color::Black).bg(Color::Yellow),
        ));
    }
    if let Some(pb) = &app.active_paste_bridge {
        right_line1_spans.push(Span::raw(" "));
        right_line1_spans.push(Span::styled(
            format!(" [{} STAGING {}] ", app.spinner_char(), pb.label),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(flash) = &app.copy_flash {
        right_line1_spans.push(Span::raw(" "));
        let style = if flash.is_error {
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD)
        };
        right_line1_spans.push(Span::styled(flash.label.clone(), style));
    }
    if let Some(term) = app.terminals.get(active_idx) {
        let sb = term.scrollback_offset();
        if sb > 0 {
            right_line1_spans.push(Span::raw(" "));
            right_line1_spans.push(Span::styled(
                format!(" [SCROLL +{sb}] "),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if !app.mouse_capture_enabled {
            right_line1_spans.push(Span::raw(" "));
            right_line1_spans.push(Span::styled(
                " [SEL MODE] ",
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Magenta)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }

    let switch_hint = "F8/Ctrl+Q: Switch / SSH";
    let right1_len: usize = right_line1_spans
        .iter()
        .map(|s| s.content.chars().count())
        .sum();
    let ws_hint = app
        .terminals
        .get(active_idx)
        .map(|t| t.workspace_display.clone())
        .unwrap_or_default();
    let right_col_width = right1_len
        .max(switch_hint.chars().count() + 1)
        .max(ws_hint.chars().count().min(36) + 1)
        .min((chunks[0].width as usize) / 3) as u16;

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(right_col_width)])
        .split(chunks[0]);

    let (chips, overflow_left, overflow_right) =
        build_terminal_tab_chips(app, active_idx, top_cols[0].width as usize);

    let mut row1_spans: Vec<Span> = Vec::new();
    let mut row2_spans: Vec<Span> = Vec::new();
    let mut row3_spans: Vec<Span> = Vec::new();
    if overflow_left {
        row1_spans.push(Span::styled(
            "◀ ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
        row2_spans.push(Span::raw("  "));
        row3_spans.push(Span::raw("  "));
    }

    for (pos, chip) in chips.iter().enumerate() {
        if pos > 0 {
            row1_spans.push(Span::raw(" "));
            row2_spans.push(Span::raw(" "));
            row3_spans.push(Span::raw(" "));
        }
        let line1_text = fit_cell_text(&chip.line1_raw, chip.rendered_width);
        let line2_text = fit_cell_text(&chip.line2_raw, chip.rendered_width);
        let line3_text = fit_cell_text(&chip.line3_raw, chip.rendered_width);

        let (style1, style2, style3) = if chip.is_active && chip.is_perm {
            let active_perm = Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD);
            (active_perm, active_perm, active_perm)
        } else if chip.is_active {
            (
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(Color::Black).bg(Color::Yellow),
                Style::default().fg(Color::Black).bg(Color::Yellow),
            )
        } else if chip.is_perm {
            let perm_style = Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD);
            (perm_style, perm_style, perm_style)
        } else if chip.is_exited {
            let exit_style = Style::default().fg(Color::DarkGray).bg(Color::Black);
            (exit_style, exit_style, exit_style)
        } else {
            (
                Style::default()
                    .fg(Color::White)
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(Color::Gray).bg(Color::DarkGray),
                Style::default().fg(chip.badge_color).bg(Color::DarkGray),
            )
        };

        row1_spans.push(Span::styled(line1_text, style1));
        row2_spans.push(Span::styled(line2_text, style2));
        row3_spans.push(Span::styled(line3_text, style3));
    }

    if overflow_right {
        row1_spans.push(Span::styled(
            " ▶",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
        row2_spans.push(Span::raw("  "));
        row3_spans.push(Span::raw("  "));
    }

    let tabs_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(top_cols[0]);
    frame.render_widget(
        Paragraph::new(Line::from(row1_spans)).style(Style::default().bg(Color::Black)),
        tabs_rows[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(row2_spans)).style(Style::default().bg(Color::Black)),
        tabs_rows[1],
    );
    frame.render_widget(
        Paragraph::new(Line::from(row3_spans)).style(Style::default().bg(Color::Black)),
        tabs_rows[2],
    );

    if right_col_width > 0 {
        let right_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .split(top_cols[1]);
        frame.render_widget(
            Paragraph::new(Line::from(right_line1_spans))
                .style(Style::default().bg(Color::Black))
                .alignment(ratatui::layout::Alignment::Right),
            right_rows[0],
        );
        let ws_display = if ws_hint.is_empty() {
            String::new()
        } else {
            let max_ws = right_col_width as usize;
            if ws_hint.chars().count() > max_ws && max_ws > 2 {
                let tail: String = ws_hint
                    .chars()
                    .rev()
                    .take(max_ws - 1)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("…{tail}")
            } else {
                ws_hint
            }
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                ws_display,
                Style::default().fg(Color::DarkGray),
            )))
            .style(Style::default().bg(Color::Black))
            .alignment(ratatui::layout::Alignment::Right),
            right_rows[1],
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                switch_hint,
                Style::default().fg(Color::DarkGray),
            )))
            .style(Style::default().bg(Color::Black))
            .alignment(ratatui::layout::Alignment::Right),
            right_rows[2],
        );
    }

    // Middle PTY viewport
    if let Some(term) = app.terminals.get(active_idx) {
        render_vt100_terminal(frame, term, chunks[1], !modal_open);
    }

    // Bottom 1-line bar
    let ssh_on = app
        .terminals
        .get(active_idx)
        .is_some_and(|t| app.terminal_ssh_enabled(t));
    let extra_count = app
        .terminals
        .get(active_idx)
        .map(|t| app.terminal_extra_mounts(t).len())
        .unwrap_or(0);
    let mounts_badge_text = if extra_count == 0 {
        String::new()
    } else if extra_count == 1 {
        " [+1 DIR]".to_string()
    } else {
        format!(" [+{extra_count} DIRS]")
    };
    let mut right_badges: Vec<Span<'static>> = Vec::new();
    if !mounts_badge_text.is_empty() {
        right_badges.push(Span::styled(
            mounts_badge_text.clone(),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }
    right_badges.push(if ssh_on {
        Span::styled(
            " [SSH: ON] ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(" [SSH: OFF] ", Style::default().fg(Color::DarkGray))
    });

    let right_badge_w = (12 + mounts_badge_text.chars().count()) as u16;
    let bottom_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(right_badge_w)])
        .split(chunks[2]);

    let bottom_line = if app
        .terminals
        .get(active_idx)
        .is_some_and(EmbeddedTerminal::is_exited)
    {
        let code_str = app
            .terminals
            .get(active_idx)
            .and_then(|t| t.exit_code)
            .map(|c| format!(" (exit {c})"))
            .unwrap_or_default();
        Line::from(vec![
            Span::styled(
                format!(" Session disconnected{code_str} "),
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  Enter/Esc: Close tab  |  r: Re-attach  |  F12 or Ctrl+\\: Manager Tabs",
                Style::default().fg(Color::Yellow),
            ),
        ])
    } else {
        let avail_w = bottom_cols[0].width as usize;
        let manager_pill = terminal_manager_pill_label();
        let mut used_w = manager_pill.chars().count();
        let mut spans = vec![Span::styled(
            manager_pill,
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )];

        if !app.mouse_capture_enabled {
            let sel_pill = " [SEL MODE] ";
            if used_w + 1 + sel_pill.chars().count() <= avail_w {
                spans.push(Span::raw(" "));
                spans.push(Span::styled(
                    sel_pill,
                    Style::default()
                        .fg(Color::White)
                        .bg(Color::Magenta)
                        .add_modifier(Modifier::BOLD),
                ));
                used_w += 1 + sel_pill.chars().count();
            }
        }

        let (optional, pinned_right) = terminal_footer_hints(app.mouse_capture_enabled);
        let rem_w = avail_w.saturating_sub(used_w + 1);
        let fitted = fit_footer_segments::<&str, _, _>(&[], &optional, &pinned_right, " | ", rem_w);
        if !fitted.is_empty() {
            spans.push(Span::raw(" "));
            for (idx, seg) in fitted.into_iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
                }
                let style = if seg.ends_with(": Help") {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                spans.push(Span::styled(seg, style));
            }
        }
        Line::from(spans)
    };
    frame.render_widget(
        Paragraph::new(bottom_line).style(Style::default().bg(Color::Black)),
        bottom_cols[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(right_badges))
            .style(Style::default().bg(Color::Black))
            .alignment(ratatui::layout::Alignment::Right),
        bottom_cols[1],
    );
}

fn render_vt100_terminal(
    frame: &mut Frame,
    term: &EmbeddedTerminal,
    area: Rect,
    show_cursor: bool,
) {
    let Ok(parser) = term.parser.lock() else {
        return;
    };
    let screen = parser.screen();
    let (screen_rows, screen_cols) = screen.size();
    let rows = area.height.min(screen_rows);
    let cols = area.width.min(screen_cols);
    let buf = frame.buffer_mut();
    let selection = term.active_selection();

    for r in 0..area.height {
        for c in 0..area.width {
            let x = area.x + c;
            let y = area.y + r;
            if r >= rows || c >= cols {
                buf[(x, y)].set_symbol(" ").set_style(Style::default());
                continue;
            }
            if let Some(cell) = screen.cell(r, c) {
                if cell.is_wide_continuation() {
                    buf[(x, y)].set_skip(true);
                    continue;
                }
                let mut fg = map_vt_color(cell.fgcolor());
                let mut bg = map_vt_color(cell.bgcolor());
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                    if fg == Color::Reset {
                        fg = Color::Black;
                    }
                    if bg == Color::Reset {
                        bg = Color::White;
                    }
                }
                let mut style = Style::default().fg(fg).bg(bg);
                if cell.bold() {
                    style = style.add_modifier(Modifier::BOLD);
                }
                if cell.italic() {
                    style = style.add_modifier(Modifier::ITALIC);
                }
                if cell.underline() {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                let selected = selection.is_some_and(|(s, e)| {
                    selection_contains(s, e, r, c)
                        || (cell.is_wide() && selection_contains(s, e, r, c.saturating_add(1)))
                });
                if selected {
                    style = Style::default().fg(Color::Black).bg(Color::Cyan);
                }
                let text = cell.contents();
                let sym = if text.is_empty() { " " } else { text.as_str() };
                buf[(x, y)].set_symbol(sym).set_style(style);
            }
        }
    }

    if show_cursor && screen.scrollback() == 0 && !screen.hide_cursor() && !term.is_exited() {
        let (cr, cc) = screen.cursor_position();
        if cr < area.height && cc < area.width {
            frame.set_cursor_position((area.x + cc, area.y + cr));
        }
    }
}

fn map_vt_color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn render_create_profile_modal(frame: &mut Frame, input: &str) {
    let area = centered_rect(50, 7, frame.area());
    frame.render_widget(Clear, area);

    let modal = Paragraph::new(vec![
        Line::from("Enter new profile name (alphanumeric, '-', '_'):"),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("> {input}"),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(Color::Yellow)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Enter: Create & Activate  |  Esc: Cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Yellow))
            .title(" New Profile "),
    );
    frame.render_widget(modal, area);
}

fn render_profile_picker_modal(frame: &mut Frame, app: &App, modal: &ProfilePickerModal) {
    let total_rows = app.profiles.len() + 1;
    let max_rows = total_rows.min(10);
    let height = (max_rows + 6)
        .min(frame.area().height.saturating_sub(2) as usize)
        .max(8) as u16;
    let width_pct = if frame.area().width < 80 { 86 } else { 54 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            format!(
                "Select profile for {}:",
                app.store.format_display_path(&app.active_workspace)
            ),
            Style::default().fg(Color::White),
        )),
        Line::from(""),
    ];

    let start = modal.selected.saturating_sub(max_rows.saturating_sub(1));
    for offset in 0..max_rows {
        let idx = start + offset;
        if idx >= total_rows {
            break;
        }
        let selected = idx == modal.selected;
        let marker = if selected { "▸ " } else { "  " };
        if idx < app.profiles.len() {
            let name = &app.profiles[idx];
            let active = if name == &app.active_profile {
                " (Active)"
            } else {
                ""
            };
            let hooks = if app.profile_has_hooks(name) {
                " [Hooks]"
            } else {
                " [No Hooks]"
            };
            if selected {
                lines.push(Line::from(Span::styled(
                    format!("{marker}{name}{hooks}{active}"),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )));
            } else {
                let mut spans = vec![Span::raw(format!("{marker}{name}"))];
                if app.profile_has_hooks(name) {
                    spans.push(Span::styled(" [Hooks]", Style::default().fg(Color::Green)));
                } else {
                    spans.push(Span::styled(
                        " [No Hooks]",
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                if !active.is_empty() {
                    spans.push(Span::styled(
                        active,
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                lines.push(Line::from(spans));
            }
        } else {
            let style = if selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Yellow)
            };
            lines.push(Line::from(Span::styled(
                format!("{marker}+ Create new profile... (n)"),
                style,
            )));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Enter: Select | H: Toggle Hooks | n: New Profile | Esc: Cancel",
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(" Choose Profile "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_terminal_switcher_modal(frame: &mut Frame, app: &App, modal: &TerminalSwitcherModal) {
    let total = app.terminals.len();
    let max_items = total.clamp(1, 8);
    let rows_per_item = 2usize;
    let desired_height = (max_items * rows_per_item + 5) as u16;
    let height = desired_height
        .min(frame.area().height.saturating_sub(2))
        .max(7);
    let width_pct = if frame.area().width < 100 { 92 } else { 78 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let active_idx = app.active_terminal_idx.min(total.saturating_sub(1));
    let selected = modal.selected.min(total.saturating_sub(1));
    let start = selected.saturating_sub(max_items.saturating_sub(1));

    let mut lines: Vec<Line> = vec![Line::from(Span::styled(
        format!(
            "Switch attached terminal ({total} open) — active: {}",
            active_idx + 1
        ),
        Style::default().fg(Color::White),
    ))];

    for offset in 0..max_items {
        let idx = start + offset;
        let Some(term) = app.terminals.get(idx) else {
            break;
        };
        let is_selected = idx == selected;
        let is_active = idx == active_idx;
        let badge = terminal_live_badge(app, term);
        let marker = if is_selected { "▸" } else { " " };
        let active_mark = if is_active { "*" } else { " " };

        let matched_sess = app.session_for_terminal(term);
        let branch_suffix = matched_sess
            .and_then(|s| s.git_branch.as_deref())
            .map(|b| format!(" · {b}"))
            .unwrap_or_default();
        let ssh_on = app.terminal_ssh_enabled(term);
        let ssh_tag = if ssh_on { "[SSH: ON]" } else { "[SSH: OFF]" };
        let extra_count = app.terminal_extra_mounts(term).len();
        let mounts_tag = if extra_count == 0 {
            String::new()
        } else if extra_count == 1 {
            "  [+1 dir]".to_string()
        } else {
            format!("  [+{extra_count} dirs]")
        };

        if is_selected {
            let row_style = Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD);
            lines.push(Line::from(Span::styled(
                format!(
                    "{marker}{active_mark}[{}] {}  [{}]  {} ({}{})  {ssh_tag}{mounts_tag}",
                    idx + 1,
                    term.label,
                    badge.detail_label,
                    term.workspace_display,
                    term.profile,
                    branch_suffix,
                ),
                row_style,
            )));
        } else {
            let mut spans = vec![
                Span::raw(format!("{marker}{active_mark}[{}] ", idx + 1)),
                Span::styled(
                    term.label.clone(),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("[{}]", badge.detail_label),
                    if badge.is_perm {
                        Style::default()
                            .fg(Color::White)
                            .bg(Color::Red)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(badge.color)
                    },
                ),
                Span::styled(
                    format!(
                        "  {} ({}{})",
                        term.workspace_display, term.profile, branch_suffix
                    ),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw("  "),
                Span::styled(
                    ssh_tag,
                    if ssh_on {
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    },
                ),
            ];
            if !mounts_tag.is_empty() {
                spans.push(Span::styled(
                    mounts_tag,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if is_active {
                spans.push(Span::styled("  [active]", Style::default().fg(Color::Cyan)));
            }
            lines.push(Line::from(spans));
        }

        let detail = matched_sess
            .map(|s| {
                let name = s.display_session_name();
                let preview = s.title();
                format!("     {name} — {preview}")
            })
            .unwrap_or_else(|| format!("     container {}", term.container_id));
        lines.push(Line::from(Span::styled(
            detail,
            Style::default().fg(if is_selected {
                Color::White
            } else {
                Color::DarkGray
            }),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        terminal_switcher_footer_text(),
        Style::default().fg(Color::DarkGray),
    )));

    let switcher_keys = format_specs_joined(TERMINAL_SWITCHER_KEYS, " / ", 2);
    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!(" Attached Terminals ({switcher_keys}) ")),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_mounts_modal(frame: &mut Frame, app: &App, modal: &MountsModal) {
    let total_rows = modal.total_rows();
    let max_visible_rows = frame.area().height.saturating_sub(11).clamp(3, 12) as usize;
    let visible_rows = total_rows.clamp(3, max_visible_rows);
    let desired_height = (visible_rows + 8) as u16;
    let max_h = frame.area().height.saturating_sub(2).max(9);
    let height = desired_height.min(max_h).max(9u16.min(max_h));
    let width_pct = if frame.area().width < 95 { 94 } else { 80 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let is_live = modal.is_live();
    let has_changes = modal.has_changes();
    let title = match &modal.target {
        MountsModalTarget::Workspace => format!(
            " Mounted Directories — {} ",
            app.store.format_display_path(&modal.primary_workspace)
        ),
        MountsModalTarget::LiveContainer { entry, .. } => format!(
            " Container Mounts (Restart to Apply) — {}:{} ",
            entry.tool_id, entry.workspace_name
        ),
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(if is_live && has_changes {
            Color::Yellow
        } else {
            Color::Cyan
        }))
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let resolved = resolve_extra_mounts(
        &app.store,
        &modal.primary_workspace,
        &modal.primary_workspace_name,
        &modal.mounts,
    );
    let orig_mounts = modal.original_mounts();

    let mut body_lines: Vec<Line> = Vec::new();
    let subtitle = if is_live {
        if has_changes {
            Span::styled(
                "Pending mount changes — press 's' or select Apply to save & restart container.",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(
                "Primary dir is locked; add/remove extra dirs or toggle ro/rw, then Apply to restart.",
                Style::default().fg(Color::DarkGray),
            )
        }
    } else {
        Span::styled(
            "Saved per workspace for all future launches & restarts (primary dir is always locked).",
            Style::default().fg(Color::DarkGray),
        )
    };
    body_lines.push(Line::from(subtitle));
    body_lines.push(Line::from(""));

    let selected = modal.selected.min(total_rows.saturating_sub(1));
    let avail_list_rows = chunks[0].height.saturating_sub(4).max(2) as usize;
    let start = selected.saturating_sub(avail_list_rows.saturating_sub(1));

    let primary_host_disp = app.store.format_display_path(&modal.primary_workspace);
    let primary_dst = format!("/workspace/{}", modal.primary_workspace_name);

    for row_idx in start..(start + avail_list_rows).min(total_rows) {
        let is_sel = row_idx == selected;
        let marker = if is_sel { "▸ " } else { "  " };

        if row_idx == 0 {
            let text =
                format!("{marker}[LOCKED]  {primary_host_disp}  ->  {primary_dst}  [rw] (primary)");
            let style = if is_sel {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            };
            body_lines.push(Line::from(Span::styled(text, style)));
        } else if row_idx <= modal.mounts.len() {
            let m_idx = row_idx - 1;
            let mount = &modal.mounts[m_idx];
            let resolved_host = resolve_path(&mount.host_path);
            let host_disp = app.store.format_display_path(&resolved_host);
            let dst = resolved
                .iter()
                .find(|r| r.host_path == resolved_host)
                .map(|r| r.container_path.as_str())
                .unwrap_or("/workspace/extra");
            let mode_tag = if mount.read_only { "[ro]" } else { "[rw]" };
            let missing = !resolved_host.is_dir();

            let diff_tag = match orig_mounts {
                Some(orig) => {
                    match orig
                        .iter()
                        .find(|o| resolve_path(&o.host_path) == resolved_host)
                    {
                        None => " [+NEW]",
                        Some(o) if o.read_only != mount.read_only => " [~MODE]",
                        Some(_) => "",
                    }
                }
                None => "",
            };
            let missing_tag = if missing { " [MISSING]" } else { "" };

            if is_sel {
                let text = format!(
                    "{marker}[EXTRA ]  {host_disp}  ->  {dst}  {mode_tag}{diff_tag}{missing_tag}"
                );
                body_lines.push(Line::from(Span::styled(
                    text,
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )));
            } else {
                let mut spans = vec![
                    Span::styled(
                        format!("{marker}[EXTRA ]  "),
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(host_disp, Style::default().fg(Color::White)),
                    Span::styled("  ->  ", Style::default().fg(Color::DarkGray)),
                    Span::styled(dst.to_string(), Style::default().fg(Color::Green)),
                    Span::raw("  "),
                    Span::styled(
                        mode_tag,
                        if mount.read_only {
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(Color::Green)
                        },
                    ),
                ];
                if !diff_tag.is_empty() {
                    spans.push(Span::styled(
                        diff_tag,
                        Style::default()
                            .fg(Color::Magenta)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                if missing {
                    spans.push(Span::styled(
                        missing_tag,
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ));
                }
                body_lines.push(Line::from(spans));
            }
        } else if row_idx == modal.add_row_index() {
            let text = format!("{marker}+ Add extra directory...  [a]");
            let style = if is_sel {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Cyan)
            };
            body_lines.push(Line::from(Span::styled(text, style)));
        } else if modal.apply_row_index() == Some(row_idx) {
            let text = format!("{marker}⟳ Apply & Restart Container...  [s / Enter]");
            let style = if is_sel {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            };
            body_lines.push(Line::from(Span::styled(text, style)));
        }
    }

    if let Some(err) = &modal.error {
        body_lines.push(Line::from(""));
        body_lines.push(Line::from(Span::styled(
            format!("! {err}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(note) = &modal.notice {
        body_lines.push(Line::from(""));
        body_lines.push(Line::from(Span::styled(
            note.clone(),
            Style::default().fg(Color::Yellow),
        )));
    }

    frame.render_widget(Paragraph::new(body_lines), chunks[0]);

    let (opt_hints, right_hints) = mounts_modal_footer_hints(is_live, has_changes);
    let fitted = fit_footer_segments::<&str, _, _>(
        &[],
        &opt_hints,
        &right_hints,
        " | ",
        chunks[1].width as usize,
    );
    let mut footer_spans: Vec<Span<'static>> = Vec::with_capacity(fitted.len() * 2);
    for (idx, seg) in fitted.into_iter().enumerate() {
        if idx > 0 {
            footer_spans.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
        }
        let style = if seg.contains("Apply & Restart") {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else if seg.ends_with(": Close") || seg.ends_with(": Cancel") {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Cyan)
        };
        footer_spans.push(Span::styled(seg, style));
    }
    frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[1]);
}

fn render_dir_prompt_modal(frame: &mut Frame, app: &App, modal: &DirPromptModal) {
    if let Some(picker) = &modal.dir_picker {
        render_dir_picker_modal(frame, app, modal, picker);
        return;
    }

    let max_suggestions = 5usize;
    let shown_suggestions = modal.suggestions.len().min(max_suggestions);
    let is_resume = matches!(modal.purpose, DirPromptPurpose::ResumeSession { .. });
    let base_rows = if is_resume { 12 } else { 11 };
    let desired_height = (base_rows
        + if shown_suggestions > 0 {
            shown_suggestions + 2
        } else {
            0
        }) as u16;
    let height = desired_height
        .min(frame.area().height.saturating_sub(2))
        .max(10);
    let width_pct = if frame.area().width < 90 { 90 } else { 74 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let mut lines: Vec<Line> = vec![Line::from(Span::styled(
        modal.reason.clone(),
        Style::default().fg(Color::White),
    ))];

    if let DirPromptPurpose::ResumeSession {
        session_tool,
        session_name,
        profile,
        ..
    } = &modal.purpose
    {
        lines.push(Line::from(vec![
            Span::styled("Session : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                format!("[{}] {}", session_tool.badge(), session_name),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  (profile: {profile})"),
                Style::default().fg(Color::DarkGray),
            ),
        ]));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            "Host Dir ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "(editable — type any path, Tab: complete, Ctrl+B: browse folders):",
            Style::default().fg(Color::DarkGray),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("  > ", Style::default().fg(Color::Yellow)),
        Span::styled(
            modal.input.clone(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(Color::Yellow)),
    ]));

    match &modal.purpose {
        DirPromptPurpose::ResumeSession {
            container_workspace_name,
            ..
        } => {
            let mount_preview = match app.expand_user_path(&modal.input) {
                Some(target) => {
                    let host_disp = app.store.format_display_path(&target);
                    let container_name = container_workspace_name
                        .clone()
                        .unwrap_or_else(|| app.store.unique_workspace_name(&target));
                    format!("{host_disp}  ->  /workspace/{container_name}")
                }
                None => "(type a host directory path, or press Ctrl+B to browse)".to_string(),
            };
            lines.push(Line::from(vec![
                Span::styled("Mount   : ", Style::default().fg(Color::Cyan)),
                Span::styled(mount_preview, Style::default().fg(Color::Green)),
            ]));
        }
        DirPromptPurpose::SelectRepoDir { .. } => {
            let (status_text, status_color) = match app.expand_user_path(&modal.input) {
                Some(target) if is_valid_repo_dir(&target) => (
                    format!(
                        "Valid repository (Dockerfile.claude found): {}",
                        app.store.format_display_path(&target)
                    ),
                    Color::Green,
                ),
                Some(target) if target.is_dir() => (
                    "Folder does not contain Dockerfile.claude".to_string(),
                    Color::Yellow,
                ),
                Some(_) => ("Folder does not exist".to_string(), Color::Red),
                None => (
                    "(type repo path, or press Ctrl+B to browse)".to_string(),
                    Color::DarkGray,
                ),
            };
            lines.push(Line::from(vec![
                Span::styled("Status  : ", Style::default().fg(Color::Cyan)),
                Span::styled(status_text, Style::default().fg(status_color)),
            ]));
        }
        DirPromptPurpose::AddExtraMount => {
            let (status_text, status_color) = match app.expand_user_path(&modal.input) {
                Some(target) if target.is_dir() => {
                    let preview_dst = if let Some(mm) = &app.mounts_modal {
                        let mut preview_list = mm.mounts.clone();
                        preview_list.push(crate::config::ExtraMount {
                            host_path: target.clone(),
                            read_only: false,
                        });
                        let resolved_target = resolve_path(&target);
                        if resolved_target == resolve_path(&mm.primary_workspace) {
                            "Primary workspace (already mounted & locked)".to_string()
                        } else {
                            let resolved_all = resolve_extra_mounts(
                                &app.store,
                                &mm.primary_workspace,
                                &mm.primary_workspace_name,
                                &preview_list,
                            );
                            let dst = resolved_all
                                .iter()
                                .find(|r| r.host_path == resolved_target)
                                .map(|r| r.container_path.as_str())
                                .unwrap_or("/workspace/extra");
                            format!(
                                "{}  ->  {dst}  [rw]",
                                app.store.format_display_path(&resolved_target)
                            )
                        }
                    } else {
                        app.store.format_display_path(&target)
                    };
                    (preview_dst, Color::Green)
                }
                Some(target) if target.exists() => {
                    ("Path exists and is not a directory".to_string(), Color::Red)
                }
                Some(target) => (
                    format!(
                        "New folder: {} (press Enter twice to create & mount)",
                        app.store.format_display_path(&target)
                    ),
                    Color::Yellow,
                ),
                None => (
                    "(type a folder path, or press Ctrl+B to browse)".to_string(),
                    Color::DarkGray,
                ),
            };
            lines.push(Line::from(vec![
                Span::styled("Mount   : ", Style::default().fg(Color::Cyan)),
                Span::styled(status_text, Style::default().fg(status_color)),
            ]));
        }
        DirPromptPurpose::SelectWorkspace => {
            let (status_text, status_color) = match app.expand_user_path(&modal.input) {
                Some(target) if target.is_dir() => {
                    let mapped = app
                        .store
                        .get_project_profile(&target)
                        .map(|p| format!(" (mapped profile: {p})"))
                        .unwrap_or_default();
                    (
                        format!(
                            "Existing folder: {}{mapped}",
                            app.store.format_display_path(&target)
                        ),
                        Color::Green,
                    )
                }
                Some(target) if target.exists() => {
                    ("Path exists and is not a directory".to_string(), Color::Red)
                }
                Some(target) => (
                    format!(
                        "New folder: {} (press Enter twice to create)",
                        app.store.format_display_path(&target)
                    ),
                    Color::Yellow,
                ),
                None => (
                    "(type a folder path, or press Ctrl+B to browse)".to_string(),
                    Color::DarkGray,
                ),
            };
            lines.push(Line::from(vec![
                Span::styled("Status  : ", Style::default().fg(Color::Cyan)),
                Span::styled(status_text, Style::default().fg(status_color)),
            ]));
        }
    }

    let confirm_verb = match &modal.purpose {
        DirPromptPurpose::ResumeSession { .. } => "resume",
        DirPromptPurpose::AddExtraMount => "mount it",
        _ => "open it",
    };
    if let Some(err) = &modal.error {
        lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(create_path) = &modal.confirm_create_path {
        lines.push(Line::from(Span::styled(
            format!(
                "Directory '{}' does not exist. Press Enter again to create it & {confirm_verb}.",
                app.store.format_display_path(create_path)
            ),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )));
    } else if let Some(hint) = &modal.hint {
        lines.push(Line::from(Span::styled(
            hint.clone(),
            Style::default().fg(Color::Cyan),
        )));
    } else {
        lines.push(Line::from(""));
    }

    if !modal.suggestions.is_empty() {
        lines.push(Line::from(Span::styled(
            "Recent workspaces (↑/↓ to pick):",
            Style::default().fg(Color::DarkGray),
        )));

        let start = modal
            .suggestion_idx
            .map(|idx| idx.saturating_sub(max_suggestions - 1))
            .unwrap_or(0);
        for (offset, path) in modal
            .suggestions
            .iter()
            .skip(start)
            .take(max_suggestions)
            .enumerate()
        {
            let idx = start + offset;
            let selected = modal.suggestion_idx == Some(idx);
            let marker = if selected { "▸ " } else { "  " };
            let tag = if *path == app.active_workspace {
                " (current)"
            } else {
                ""
            };
            let style = if selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            lines.push(Line::from(Span::styled(
                format!("{marker}{}{tag}", app.store.format_display_path(path)),
                style,
            )));
        }
    }

    let action_label = match &modal.purpose {
        DirPromptPurpose::ResumeSession { .. } => "Resume",
        DirPromptPurpose::AddExtraMount => "Add Mount",
        DirPromptPurpose::SelectRepoDir { .. } => "Use Repo",
        DirPromptPurpose::SelectWorkspace => "Open",
    };
    let modal_title = match &modal.purpose {
        DirPromptPurpose::SelectWorkspace => " Open / Create Workspace Folder ".to_string(),
        DirPromptPurpose::AddExtraMount => " Add Extra Mounted Directory ".to_string(),
        DirPromptPurpose::SelectRepoDir { .. } => {
            " Select Dockerfiles Repository Directory ".to_string()
        }
        DirPromptPurpose::ResumeSession { tool, .. } => {
            format!(" Resume {} in Host Directory ", tool.display_name())
        }
    };

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!(
            "Enter: {action_label} | ↑/↓: Recents | Tab: Complete | Ctrl+B: Browse Dirs | Ctrl+U: Clear | Esc: Cancel"
        ),
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(modal_title),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_dir_picker_modal(
    frame: &mut Frame,
    app: &App,
    modal: &DirPromptModal,
    picker: &DirPicker,
) {
    let entries = picker.visible_entries();
    let max_rows = frame.area().height.saturating_sub(13).clamp(5, 12) as usize;
    let height = (max_rows + 9)
        .min(frame.area().height.saturating_sub(2) as usize)
        .max(11) as u16;
    let width_pct = if frame.area().width < 90 { 90 } else { 76 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let is_creating = picker.new_dir.is_some();
    let browse_title = if is_creating {
        " Create New Folder ".to_string()
    } else {
        match &modal.purpose {
            DirPromptPurpose::SelectWorkspace => " Browse Workspace Folder ".to_string(),
            DirPromptPurpose::AddExtraMount => " Browse Extra Mounted Directory ".to_string(),
            DirPromptPurpose::SelectRepoDir { .. } => " Browse for Repository Folder ".to_string(),
            DirPromptPurpose::ResumeSession { tool, .. } => {
                format!(" Browse Host Directory — {} ", tool.display_name())
            }
        }
    };
    let border_color = if is_creating {
        Color::Yellow
    } else {
        Color::Cyan
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .title(browse_title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let current_disp = app.store.format_display_path(&picker.current_dir);
    let highlighted_path = picker.pick_highlighted();
    let highlighted_disp = app.store.format_display_path(&highlighted_path);

    let pos_label = if entries.is_empty() {
        "0/0".to_string()
    } else {
        format!("{}/{}", picker.selected + 1, entries.len())
    };
    let hidden_label = if picker.show_hidden { "on" } else { "off" };

    let second_line = if let Some(draft) = &picker.new_dir {
        if draft.input.is_empty() {
            Line::from(vec![
                Span::styled(
                    "New Dir : ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default().bg(Color::Yellow)),
                Span::styled(
                    " (type folder name, e.g. my-app or sub/dir)",
                    Style::default().fg(Color::DarkGray),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(
                    "New Dir : ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    draft.input.clone(),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default().bg(Color::Yellow)),
            ])
        }
    } else if picker.filter.is_empty() {
        Line::from(vec![
            Span::styled("Filter  : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                "(type to filter subdirectories)",
                Style::default().fg(Color::DarkGray),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled("Filter  : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                picker.filter.clone(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(Color::Yellow)),
        ])
    };

    let third_line = if let Some(draft) = &picker.new_dir {
        let (preview_text, preview_color) = match picker.preview_new_dir_target(&draft.input) {
            Ok(target) if target.is_dir() => (
                format!(
                    "{}  (already exists)",
                    app.store.format_display_path(&target)
                ),
                Color::Yellow,
            ),
            Ok(target) if target.exists() => (
                format!("{}  (file exists)", app.store.format_display_path(&target)),
                Color::Red,
            ),
            Ok(target) => (app.store.format_display_path(&target), Color::Green),
            Err(_) if draft.input.trim().is_empty() => {
                let prefix = if current_disp.ends_with('/') {
                    current_disp.clone()
                } else {
                    format!("{current_disp}/")
                };
                (format!("{prefix}<folder>"), Color::DarkGray)
            }
            Err(msg) => (msg.to_string(), Color::Red),
        };
        Line::from(vec![
            Span::styled("Create  : ", Style::default().fg(Color::Cyan)),
            Span::styled(preview_text, Style::default().fg(preview_color)),
        ])
    } else if matches!(
        entries.get(picker.selected),
        Some(DirPickerEntry::NewFolder)
    ) {
        Line::from(vec![
            Span::styled("Create  : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                format!("Press Enter or Ctrl+N to create a folder inside {current_disp}"),
                Style::default().fg(Color::Yellow),
            ),
        ])
    } else {
        match &modal.purpose {
            DirPromptPurpose::ResumeSession {
                container_workspace_name,
                ..
            } => {
                let container_name = container_workspace_name
                    .clone()
                    .unwrap_or_else(|| app.store.unique_workspace_name(&highlighted_path));
                Line::from(vec![
                    Span::styled("Mount   : ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!("{highlighted_disp}  ->  /workspace/{container_name}"),
                        Style::default().fg(Color::Green),
                    ),
                ])
            }
            DirPromptPurpose::SelectRepoDir { .. } => {
                let suffix = if is_valid_repo_dir(&highlighted_path) {
                    "  [Dockerfile.claude found]"
                } else {
                    ""
                };
                Line::from(vec![
                    Span::styled("Repo    : ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!("{highlighted_disp}{suffix}"),
                        if is_valid_repo_dir(&highlighted_path) {
                            Style::default().fg(Color::Green)
                        } else {
                            Style::default().fg(Color::Yellow)
                        },
                    ),
                ])
            }
            DirPromptPurpose::AddExtraMount => Line::from(vec![
                Span::styled("Mount   : ", Style::default().fg(Color::Cyan)),
                Span::styled(highlighted_disp, Style::default().fg(Color::Green)),
            ]),
            DirPromptPurpose::SelectWorkspace => Line::from(vec![
                Span::styled("Select  : ", Style::default().fg(Color::Cyan)),
                Span::styled(highlighted_disp, Style::default().fg(Color::Green)),
            ]),
        }
    };

    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled("Current : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                current_disp,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ({pos_label} · hidden: {hidden_label})"),
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        second_line,
        third_line,
    ];

    if let Some(err) = picker
        .new_dir
        .as_ref()
        .and_then(|draft| draft.error.as_deref())
    {
        lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(err) = &picker.read_error {
        lines.push(Line::from(Span::styled(
            err.clone(),
            Style::default().fg(Color::Red),
        )));
    } else {
        lines.push(Line::from(""));
    }

    let has_matching_subdirs = picker.has_matching_subdirs();
    let filter_trimmed = picker.filter.trim();
    let list_rows = (chunks[0].height as usize).saturating_sub(4).max(1);
    let start = picker.selected.saturating_sub(list_rows.saturating_sub(1));
    for (offset, entry) in entries.iter().skip(start).take(list_rows).enumerate() {
        let idx = start + offset;
        let is_sel = !is_creating && idx == picker.selected;
        let marker = if is_sel { "▸ " } else { "  " };
        let label = match entry {
            DirPickerEntry::UseCurrent => format!("{marker}✓ .  (use current directory)"),
            DirPickerEntry::Parent => format!("{marker}← .. (parent directory)"),
            DirPickerEntry::NewFolder => {
                if !filter_trimmed.is_empty() && !has_matching_subdirs {
                    format!("{marker}+ Create \"{filter_trimmed}\"...  [Ctrl+N]")
                } else {
                    format!("{marker}+ New folder...  [Ctrl+N]")
                }
            }
            DirPickerEntry::Subdir { name, .. } => format!("{marker}  {name}/"),
        };
        let style = if is_creating {
            Style::default().fg(Color::DarkGray)
        } else if is_sel {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            match entry {
                DirPickerEntry::UseCurrent => Style::default().fg(Color::Green),
                DirPickerEntry::Parent => Style::default().fg(Color::Yellow),
                DirPickerEntry::NewFolder => Style::default().fg(Color::Cyan),
                DirPickerEntry::Subdir { .. } => Style::default().fg(Color::Gray),
            }
        };
        lines.push(Line::from(Span::styled(label, style)));
    }

    frame.render_widget(Paragraph::new(lines), chunks[0]);

    let (opt_hints, right_hints) = if is_creating {
        dir_picker_new_dir_footer_hints()
    } else {
        dir_picker_footer_hints(picker.allow_create)
    };
    let fitted = fit_footer_segments::<&str, _, _>(
        &[],
        &opt_hints,
        &right_hints,
        " | ",
        chunks[1].width as usize,
    );
    let mut footer_spans: Vec<Span<'static>> = Vec::with_capacity(fitted.len() * 2);
    for (idx, seg) in fitted.into_iter().enumerate() {
        if idx > 0 {
            footer_spans.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
        }
        let style = if seg.starts_with("Ctrl+N:") || seg.starts_with("Enter: Create") {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else if seg.ends_with(": Back") || seg.ends_with(": Cancel") {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        footer_spans.push(Span::styled(seg, style));
    }
    frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[1]);
}

fn render_build_picker_modal(frame: &mut Frame, app: &App, modal: &BuildModal) {
    let height = 14u16.min(frame.area().height.saturating_sub(2)).max(11);
    let width_pct = if frame.area().width < 100 { 92 } else { 78 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let repo_span = match &modal.repo_dir {
        Some(dir) => Span::styled(
            app.store.format_display_path(dir),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        None => Span::styled(
            "(not found — press 'd' to locate repository)",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
    };

    let cache_span = if modal.no_cache {
        Span::styled(
            "--no-cache [ON]  (fresh CLI upgrade)",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            "--no-cache [OFF]  (cached fast rebuild)",
            Style::default().fg(Color::Yellow),
        )
    };

    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled("Repo Dir : ", Style::default().fg(Color::Cyan)),
            repo_span,
            Span::styled("   [d] Change", Style::default().fg(Color::DarkGray)),
        ]),
        Line::from(vec![
            Span::styled("Cache    : ", Style::default().fg(Color::Cyan)),
            cache_span,
            Span::styled("   [c] Toggle", Style::default().fg(Color::DarkGray)),
        ]),
        Line::from(""),
    ];

    let spinner = app.spinner_char();
    for (idx, &tool) in BUILDABLE_TOOLS.iter().enumerate() {
        let selected = modal.selected == idx;
        let marker = if selected { "▸ " } else { "  " };
        let status = app.tool_image_status(tool);
        let label = format!(
            "{marker}{:<14} ({})",
            tool.display_name(),
            tool.image_name()
        );
        if selected {
            let badge = match status {
                Some(s) if s.built => match format_image_built_date_age(s) {
                    Some(info) => format!(" [Built · {info}]"),
                    None => " [Built]".to_string(),
                },
                Some(_) => " [Not Built]".to_string(),
                None => format!(" [{spinner} Checking...]"),
            };
            lines.push(Line::from(Span::styled(
                format!("{label}{badge}"),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
        } else {
            let mut spans = vec![Span::raw(label)];
            match status {
                Some(s) if s.built => {
                    spans.push(Span::styled(" [Built", Style::default().fg(Color::Green)));
                    if let Some(info) = format_image_built_date_age(s) {
                        spans.push(Span::styled(
                            format!(" · {info}"),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    spans.push(Span::styled("]", Style::default().fg(Color::Green)));
                }
                Some(_) => {
                    spans.push(Span::styled(
                        " [Not Built]",
                        Style::default().fg(Color::Red),
                    ));
                }
                None => {
                    spans.push(Span::styled(
                        format!(" [{spinner} Checking...]"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            lines.push(Line::from(spans));
        }
    }

    let all_idx = BUILDABLE_TOOLS.len();
    let all_selected = modal.selected == all_idx;
    let all_marker = if all_selected { "▸ " } else { "  " };
    lines.push(Line::from(Span::styled(
        format!(
            "{all_marker}Build All Images ({} images)",
            BUILDABLE_TOOLS.len()
        ),
        if all_selected {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        },
    )));

    if let Some(err) = &modal.error {
        lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(""));
    }

    lines.push(Line::from(Span::styled(
        "Enter: Build in Modal | c/Space: Toggle --no-cache | d: Repo Dir | Esc: Cancel",
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(" Build / Rebuild Docker Images "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_build_log_modal(frame: &mut Frame, app: &App, build: &ActiveBuild) {
    let total_height = frame.area().height;
    let height = ((total_height as u32 * 84) / 100)
        .max(12)
        .min(total_height.saturating_sub(2) as u32) as u16;
    let width_pct = if frame.area().width < 90 { 94 } else { 88 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let (status_badge, border_color) = match &build.finished {
        None if build.is_cancelling() => {
            (format!("{} CANCELLING", app.spinner_char()), Color::Yellow)
        }
        None => (format!("{} RUNNING", app.spinner_char()), Color::Cyan),
        Some(o) if o.cancelled => ("CANCELLED".to_string(), Color::Yellow),
        Some(o) if o.failed.is_empty() => ("DONE".to_string(), Color::Green),
        Some(_) => ("FAILED".to_string(), Color::Red),
    };

    let title = format!(
        " Building {} ({}) — {} [{}/{}] ",
        build.current_tool.display_name(),
        build.current_tool.image_name(),
        status_badge,
        build.current_index + 1,
        build.targets.len().max(1)
    );

    let inner_height = area.height.saturating_sub(2) as usize;
    // Reserve 4 lines inside the modal: meta header, divider, blank/outcome line, footer help
    let log_viewport = inner_height.saturating_sub(4).max(3);
    let total_lines = build.lines.len();
    let max_scroll = total_lines.saturating_sub(log_viewport);
    let effective_from_bottom = build.scroll_from_bottom.min(max_scroll);
    let start_idx = max_scroll - effective_from_bottom;
    let end_idx = (start_idx + log_viewport).min(total_lines);

    let scroll_badge = if effective_from_bottom == 0 {
        "FOLLOW".to_string()
    } else {
        format!("SCROLLED +{effective_from_bottom}")
    };

    let cache_tag = if build.no_cache {
        "--no-cache"
    } else {
        "cached"
    };

    let mut lines: Vec<Line> = Vec::with_capacity(inner_height);
    lines.push(Line::from(vec![
        Span::styled("Repo: ", Style::default().fg(Color::Cyan)),
        Span::raw(app.store.format_display_path(&build.repo_dir)),
        Span::styled(
            format!("  ·  {cache_tag}  ·  {total_lines} lines  ·  [{scroll_badge}]"),
            Style::default().fg(Color::DarkGray),
        ),
    ]));

    let divider_width = area.width.saturating_sub(4) as usize;
    lines.push(Line::from(Span::styled(
        "─".repeat(divider_width.min(200)),
        Style::default().fg(Color::DarkGray),
    )));

    for raw in &build.lines[start_idx..end_idx] {
        let style = if raw.starts_with("=== ") || raw.starts_with("--- Finished") {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else if raw.starts_with("--- Build failed")
            || raw.starts_with("Error:")
            || raw.starts_with("ERROR:")
        {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        } else if raw.starts_with("--- Build cancelled") || raw.starts_with("Cancelling") {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else if raw.starts_with('#') {
            Style::default().fg(Color::White)
        } else {
            Style::default().fg(Color::Gray)
        };
        lines.push(Line::from(Span::styled(raw.clone(), style)));
    }

    // Pad unused log rows so footer stays anchored at bottom of modal
    let rendered = end_idx.saturating_sub(start_idx);
    for _ in rendered..log_viewport {
        lines.push(Line::from(""));
    }

    if let Some(outcome) = &build.finished {
        let (summary, color) = if outcome.cancelled {
            ("Build cancelled.", Color::Yellow)
        } else if outcome.failed.is_empty() {
            (
                "Build completed successfully! Image statuses refreshed.",
                Color::Green,
            )
        } else {
            ("Build failed — scroll up to inspect errors.", Color::Red)
        };
        lines.push(Line::from(Span::styled(
            summary,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "Enter/Esc: Close | r: Build Another | ↑/↓/PgUp/PgDn: Scroll | End: Bottom",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "↑/↓/PgUp/PgDn: Scroll | End: Follow Tail | x: Cancel Build | Esc: Run in Background",
            Style::default().fg(Color::DarkGray),
        )));
    }

    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .title(title),
    );
    frame.render_widget(widget, area);
}

fn render_help_modal(frame: &mut Frame, modal: &HelpModal) {
    let sections = ordered_help_sections(modal.focused_tab);
    let total_lines = help_content_line_count(modal.focused_tab);
    let height = help_modal_outer_height(total_lines, frame.area().height);
    let width_pct = if frame.area().width < 95 { 94 } else { 82 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let inner_height = area.height.saturating_sub(2);
    let body_rows = inner_height.saturating_sub(1).max(1) as usize;
    let max_scroll = total_lines.saturating_sub(body_rows);
    let scroll_y = modal.scroll.min(max_scroll);

    let pos_label = if total_lines <= body_rows {
        "All".to_string()
    } else {
        format!(
            "{}-{} / {}",
            scroll_y + 1,
            (scroll_y + body_rows).min(total_lines),
            total_lines
        )
    };

    let help_keys = format_specs_joined(HELP_OPEN_KEYS, " / ", 2);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(format!(" Keyboard Shortcuts ({help_keys})  [{pos_label}] "));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let key_col = if chunks[0].width < 66 { 18 } else { 22 };
    let mut lines: Vec<Line> = Vec::with_capacity(total_lines);
    for (idx, section) in sections.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::from(""));
        }
        let mut header_spans = vec![Span::styled(
            section.title,
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )];
        if section.tab == Some(modal.focused_tab) {
            header_spans.push(Span::styled(
                "  [current]",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        lines.push(Line::from(header_spans));

        for entry in &section.entries {
            let key_padded = format!("{:<width$}", entry.keys, width = key_col);
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    key_padded,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(entry.description, Style::default().fg(Color::White)),
            ]));
        }
    }

    frame.render_widget(
        Paragraph::new(lines).scroll((scroll_y as u16, 0)),
        chunks[0],
    );

    let (help_opt, help_right) = help_modal_footer_hints();
    let footer_segs = fit_footer_segments::<&str, _, _>(
        &[],
        &help_opt,
        &help_right,
        " | ",
        chunks[1].width as usize,
    );
    let mut footer_spans: Vec<Span<'static>> = Vec::with_capacity(footer_segs.len() * 2);
    for (idx, seg) in footer_segs.into_iter().enumerate() {
        if idx > 0 {
            footer_spans.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
        }
        let style = if seg.ends_with(": Close") {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        footer_spans.push(Span::styled(seg, style));
    }
    frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[1]);
}

fn centered_rect(percent_x: u16, height: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(height),
            Constraint::Min(1),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

fn format_epoch_date_age(epoch_secs: u64) -> String {
    let Some(ts) = DateTime::<Utc>::from_timestamp(epoch_secs as i64, 0) else {
        return "-".to_string();
    };
    let date = ts.with_timezone(&Local).format("%Y-%m-%d %H:%M");
    let age = format_relative_time(Some(ts));
    format!("{date} · {age}")
}

fn render_options_modal(frame: &mut Frame, app: &App, modal: &OptionsModal) {
    let has_saved = app.saved_snapshot.is_some();
    let total_rows = if has_saved { 10usize } else { 8usize };
    // 3 header lines + (label + hint + blank spacer) per option + 1 footer line + 2 borders
    let desired_height = (3 + total_rows * 3 + 1 + 2) as u16;
    let height = desired_height
        .min(frame.area().height.saturating_sub(2))
        .max(12);
    let width_pct = if frame.area().width < 95 { 94 } else { 78 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let live_count = app.running_containers.len();
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let selected = modal.selected.min(total_rows.saturating_sub(1));

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            format!(
                "Config file: {}",
                app.store.format_display_path(&app.store.options_file())
            ),
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(match &app.saved_snapshot {
            Some(snap) => Span::styled(
                format!(
                    "Saved snapshot: {} session(s) ({})",
                    snap.sessions.len(),
                    format_epoch_date_age(snap.saved_at_epoch)
                ),
                Style::default().fg(Color::Cyan),
            ),
            None => Span::styled("Saved snapshot: none", Style::default().fg(Color::DarkGray)),
        }),
        Line::from(""),
    ];

    // Row 0: 3-way segmented QuitBehavior switch
    {
        let is_sel = selected == 0;
        let marker = if is_sel { "▸ " } else { "  " };
        let mut spans = vec![Span::styled(
            format!("{marker}On quit: "),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            },
        )];
        for mode in QuitBehavior::ALL {
            let active = app.options.quit_behavior == mode;
            let pill = if active {
                format!(" [{}] ", mode.short_label())
            } else {
                format!("  {}  ", mode.short_label())
            };
            let style = if active {
                let bg = match mode {
                    QuitBehavior::StopAndSave => Color::Green,
                    QuitBehavior::KeepRunning => Color::Cyan,
                    QuitBehavior::StopNoSave => Color::Yellow,
                };
                Style::default()
                    .fg(Color::Black)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(pill, style));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        lines.push(Line::from(Span::styled(
            format!("     {}", app.options.quit_behavior.description()),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    // Row 1: 2-way segmented Tab 1 SessionStartMode switch
    {
        let is_sel = selected == 1;
        let marker = if is_sel { "▸ " } else { "  " };
        let mut spans = vec![Span::styled(
            format!("{marker}Tab 1 launch: "),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            },
        )];
        for mode in SessionStartMode::ALL {
            let active = app.options.launch_session_mode == mode;
            let pill = if active {
                format!(" [{}] ", mode.short_label())
            } else {
                format!("  {}  ", mode.short_label())
            };
            let style = if active {
                let bg = match mode {
                    SessionStartMode::New => Color::Green,
                    SessionStartMode::ContinueRecent => Color::Yellow,
                };
                Style::default()
                    .fg(Color::Black)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(pill, style));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        lines.push(Line::from(Span::styled(
            format!("     {}", app.options.launch_session_mode.description()),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    let pre_action_rows: Vec<(usize, String, &'static str, Color)> = vec![
        (
            2,
            format!(
                "{} Auto-restore saved sessions on startup",
                check(app.options.auto_restore_on_launch)
            ),
            "Otherwise show a startup restore prompt when snapshot exists",
            Color::White,
        ),
        (
            3,
            format!(
                "{} Re-open Tab 4 terminals on restore",
                check(app.options.reopen_terminals_on_restore)
            ),
            "Reattach previously opened Tab 4 terminal tabs automatically",
            Color::White,
        ),
    ];

    for (idx, label, desc, color) in pre_action_rows {
        let is_sel = idx == selected;
        let marker = if is_sel { "▸ " } else { "  " };
        if is_sel {
            lines.push(Line::from(Span::styled(
                format!("{marker}{label}"),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                format!("{marker}{label}"),
                Style::default().fg(color),
            )));
        }
        lines.push(Line::from(Span::styled(
            format!("     {desc}"),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    // Row 4: Inline Recent projects limit selector
    {
        let is_sel = selected == 4;
        let marker = if is_sel { "▸ " } else { "  " };
        let mut spans = vec![Span::styled(
            format!("{marker}Recent projects: "),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            },
        )];
        let mut presets: Vec<usize> = RECENT_PROJECT_LIMIT_PRESETS.to_vec();
        if !presets.contains(&app.options.max_recents) {
            presets.push(app.options.max_recents);
            presets.sort_unstable();
        }
        for preset in presets {
            let active = app.options.max_recents == preset;
            let pill = if active {
                format!(" [{preset}] ")
            } else {
                format!("  {preset}  ")
            };
            let style = if active {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(pill, style));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        let limit_desc = match app.store.env_max_recents_override {
            Some(env_n) => format!(
                "     Max recent projects tracked per profile (AI_DOCKER_MAX_RECENTS={env_n} overrides this)"
            ),
            None => "     Max recent projects tracked per profile in Tab 3 (default: 100)".to_string(),
        };
        lines.push(Line::from(Span::styled(
            limit_desc,
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    // Row 5: 4-way segmented Tab 4 background sync switch
    {
        let is_sel = selected == 5;
        let marker = if is_sel { "▸ " } else { "  " };
        let mut spans = vec![Span::styled(
            format!("{marker}Tab 4 sync: "),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            },
        )];
        for mode in TerminalRefreshMode::ALL {
            let active = app.options.terminal_refresh_mode == mode;
            let pill = if active {
                format!(" [{}] ", mode.short_label())
            } else {
                format!("  {}  ", mode.short_label())
            };
            let style = if active {
                let bg = match mode {
                    TerminalRefreshMode::Fast => Color::Yellow,
                    TerminalRefreshMode::Balanced => Color::Green,
                    TerminalRefreshMode::LowCpu => Color::Cyan,
                    TerminalRefreshMode::Paused => Color::Magenta,
                };
                Style::default()
                    .fg(Color::Black)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(pill, style));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        lines.push(Line::from(Span::styled(
            format!("     {}", app.options.terminal_refresh_mode.description()),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    // Row 6: Open Notification Settings sub-modal
    {
        let is_sel = selected == 6;
        let marker = if is_sel { "▸ " } else { "  " };
        let summary = app.options.notifications.active_channels_summary();
        let active = app.options.notifications.any_channel_enabled();
        let triggers = match (
            app.options.notifications.notify_on_permission,
            app.options.notifications.notify_on_ready,
        ) {
            (true, true) => "PERM, Ready",
            (true, false) => "PERM only",
            (false, true) => "Ready only",
            (false, false) => "No triggers",
        };
        let pill_style = if is_sel {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else if active {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Cyan)
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{marker}Notifications [n]: "),
                if is_sel {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                },
            ),
            Span::styled(format!(" {summary} ({triggers}) "), pill_style),
            Span::styled("  → Configure & Test", Style::default().fg(Color::DarkGray)),
        ]));
        lines.push(Line::from(Span::styled(
            "     Multi-channel alerts: OS Desktop, Terminal OSC/Bell & ntfy.sh push",
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    let mut row_defs: Vec<(usize, String, &'static str, Color)> = vec![(
        7,
        format!(
            "Stop, Save & Quit Now [S]  ({live_count} live container{})",
            if live_count == 1 { "" } else { "s" }
        ),
        "Immediately save live sessions to disk, stop containers, and quit",
        if live_count > 0 {
            Color::Yellow
        } else {
            Color::DarkGray
        },
    )];

    if let Some(snap) = &app.saved_snapshot {
        let count = snap.sessions.len();
        row_defs.push((
            8,
            format!("Restore Saved Snapshot Now [R]  ({count} saved)"),
            "Relaunch saved suspended containers right now",
            Color::Green,
        ));
        row_defs.push((
            9,
            "Discard Saved Snapshot [X]".to_string(),
            "Clear suspended-sessions.json without launching",
            Color::Red,
        ));
    }

    for (idx, label, desc, color) in row_defs {
        let is_sel = idx == selected;
        let marker = if is_sel { "▸ " } else { "  " };
        if is_sel {
            lines.push(Line::from(Span::styled(
                format!("{marker}{label}"),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                format!("{marker}{label}"),
                Style::default().fg(color),
            )));
        }
        lines.push(Line::from(Span::styled(
            format!("     {desc}"),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        lines.push(Line::from(""));
    }

    lines.push(Line::from(Span::styled(
        "Enter/Space/←/→: Change | N: Notifications | S: Suspend & Quit | R: Restore | X: Discard | Esc: Close",
        Style::default().fg(Color::DarkGray),
    )));

    let inner_height = area.height.saturating_sub(2) as usize;
    let selected_bottom_line = 3 + selected * 3 + 2;
    let scroll_y = selected_bottom_line.saturating_sub(inner_height.saturating_sub(1)) as u16;

    let widget = Paragraph::new(lines)
        .scroll((scroll_y, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(" Options (o) "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn mask_secret_preview(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        return "•".repeat(chars.len());
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("••••{tail}")
}

fn format_with_cursor(text: &str, cursor: usize) -> String {
    let pos = cursor.min(text.len());
    let (left, right) = text.split_at(pos);
    format!("{left}▏{right}")
}

fn render_notification_settings_modal(
    frame: &mut Frame,
    app: &App,
    modal: &NotificationSettingsModal,
) {
    let width_pct = if frame.area().width < 100 { 94 } else { 82 };
    let height = frame.area().height.saturating_sub(2).clamp(16, 42);
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let n = &app.options.notifications;
    let selected = modal.selected.min(13);
    let check = |on: bool| if on { "[x]" } else { "[ ]" };

    let mut lines: Vec<Line> = Vec::new();
    let mut row_bottom_lines = [0usize; 14];

    lines.push(Line::from(vec![
        Span::styled("Active channels: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            n.active_channels_summary(),
            Style::default()
                .fg(if n.any_channel_enabled() {
                    Color::Green
                } else {
                    Color::Yellow
                })
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    if app.options.terminal_refresh_mode == TerminalRefreshMode::Paused && n.any_channel_enabled() {
        lines.push(Line::from(Span::styled(
            "⚠ Tab 4 sync is Paused in Options — notifications won't detect changes while in Tab 4",
            Style::default().fg(Color::Yellow),
        )));
    }
    lines.push(Line::from(Span::styled(
        "─── Delivery Channels (multi-select: enable any combination) ───",
        Style::default().fg(Color::Cyan),
    )));

    let channels: [(usize, bool, &str, &str); 4] = [
        (
            0,
            n.channel_os_desktop,
            "Native OS Desktop",
            "macOS Notification Center / Linux notify-send / Windows Toast",
        ),
        (
            1,
            n.channel_terminal_osc,
            "Terminal Notification (OSC 9 / 777)",
            "Native banner & Dock badge in iTerm2, Ghostty, WezTerm (works over SSH)",
        ),
        (
            2,
            n.channel_terminal_bell,
            "Terminal Bell (\\x07)",
            "Bounces terminal Dock icon / highlights tab on alert",
        ),
        (
            3,
            n.channel_ntfy,
            "ntfy.sh Push Notification",
            "Sends HTTP push to phone/desktop via topic below (uses curl)",
        ),
    ];

    for (idx, enabled, label, desc) in channels {
        let is_sel = selected == idx;
        let marker = if is_sel { "▸ " } else { "  " };
        let style = if is_sel {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else if enabled {
            Style::default().fg(Color::Green)
        } else {
            Style::default().fg(Color::White)
        };
        lines.push(Line::from(Span::styled(
            format!("{marker}{} {label}", check(enabled)),
            style,
        )));
        lines.push(Line::from(Span::styled(
            format!("      {desc}"),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        row_bottom_lines[idx] = lines.len().saturating_sub(1);
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "─── Triggers & Rules ───",
        Style::default().fg(Color::Cyan),
    )));

    // Row 4 & 5: Trigger checkboxes
    for (idx, enabled, label) in [
        (
            4usize,
            n.notify_on_permission,
            "Permission Requested (Claude PERM! prompts)",
        ),
        (
            5usize,
            n.notify_on_ready,
            "Agent Ready / Turn Finished (Thinking/Tool → Waiting for input)",
        ),
    ] {
        let is_sel = selected == idx;
        let marker = if is_sel { "▸ " } else { "  " };
        lines.push(Line::from(Span::styled(
            format!("{marker}{} {label}", check(enabled)),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else if enabled {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::White)
            },
        )));
        row_bottom_lines[idx] = lines.len().saturating_sub(1);
    }

    // Row 6: Focus rule segmented switch
    {
        let is_sel = selected == 6;
        let marker = if is_sel { "▸ " } else { "  " };
        let mut spans = vec![Span::styled(
            format!("{marker}Focus rule: "),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            },
        )];
        for mode in NotifyFocusPolicy::ALL {
            let active = n.focus_policy == mode;
            let pill = if active {
                format!(" [{}] ", mode.short_label())
            } else {
                format!("  {}  ", mode.short_label())
            };
            let style = if active {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(pill, style));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        lines.push(Line::from(Span::styled(
            format!("      {}", n.focus_policy.description()),
            Style::default().fg(if is_sel { Color::Gray } else { Color::DarkGray }),
        )));
        row_bottom_lines[6] = lines.len().saturating_sub(1);
    }

    // Row 7: Sound enabled
    {
        let is_sel = selected == 7;
        let marker = if is_sel { "▸ " } else { "  " };
        lines.push(Line::from(Span::styled(
            format!(
                "{marker}{} Notification sound (OS desktop sound)",
                check(n.sound_enabled)
            ),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else if n.sound_enabled {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::White)
            },
        )));
        row_bottom_lines[7] = lines.len().saturating_sub(1);
    }

    // Row 8: Ready cooldown segmented selector
    {
        let is_sel = selected == 8;
        let marker = if is_sel { "▸ " } else { "  " };
        let mut spans = vec![Span::styled(
            format!("{marker}Ready cooldown: "),
            if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            },
        )];
        for &sec in &NOTIFY_COOLDOWN_PRESETS {
            let active = n.cooldown_secs == sec;
            let pill = if active {
                format!(" [{sec}s] ")
            } else {
                format!("  {sec}s  ")
            };
            spans.push(Span::styled(
                pill,
                if active {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
            ));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        row_bottom_lines[8] = lines.len().saturating_sub(1);
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "─── ntfy.sh Configuration (Enter or 'e' to edit) ───",
        Style::default().fg(Color::Cyan),
    )));

    let text_fields: [(usize, &str, String, &str); 4] = [
        (
            9,
            "ntfy Topic:          ",
            n.ntfy_topic.clone(),
            "(required — e.g. my-ai-docker-alerts)",
        ),
        (
            10,
            "ntfy Subject/Title:  ",
            n.ntfy_title_prefix.clone(),
            "(default: ai-docker)",
        ),
        (
            11,
            "ntfy Server URL:     ",
            n.ntfy_server_url.clone(),
            "(default: https://ntfy.sh)",
        ),
        (
            12,
            "ntfy Token:          ",
            mask_secret_preview(&n.ntfy_token),
            "(optional — or set AI_DOCKER_NTFY_TOKEN)",
        ),
    ];

    for (idx, label, display_val, placeholder) in text_fields {
        let is_sel = selected == idx;
        let marker = if is_sel { "▸ " } else { "  " };
        let editing_this = modal.editing.as_ref().filter(|e| e.row == idx);
        let label_style = if is_sel {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let mut spans = vec![Span::styled(format!("{marker}{label}"), label_style)];
        if let Some(edit) = editing_this {
            spans.push(Span::styled(
                format!(" {} ", format_with_cursor(&edit.text, edit.cursor)),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ));
        } else if display_val.trim().is_empty() {
            spans.push(Span::styled(
                placeholder,
                Style::default().fg(Color::DarkGray),
            ));
        } else {
            spans.push(Span::styled(display_val, Style::default().fg(Color::Green)));
        }
        lines.push(Line::from(spans));
        if idx == 9 {
            if let Some(url) = n.ntfy_post_url() {
                lines.push(Line::from(Span::styled(
                    format!("      Target: {url}"),
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }
        row_bottom_lines[idx] = lines.len().saturating_sub(1);
    }

    lines.push(Line::from(""));
    // Row 13: Send Test Notification action
    {
        let is_sel = selected == 13;
        let marker = if is_sel { "▸ " } else { "  " };
        lines.push(Line::from(Span::styled(
            format!("{marker}Send Test Notification [t]"),
            if is_sel {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            },
        )));
        row_bottom_lines[13] = lines.len().saturating_sub(1);
    }

    if let Some((ok, msg)) = &modal.last_test_result {
        let icon = if *ok { "✓" } else { "✗" };
        let col = if *ok { Color::Green } else { Color::Red };
        lines.push(Line::from(Span::styled(
            format!("  {icon} {msg}"),
            Style::default().fg(col),
        )));
    }

    lines.push(Line::from(""));
    let footer_hint = if modal.editing.is_some() {
        "Typing inline — Enter: Save | ←/→/Home/End: Cursor | Backspace/Del | Esc: Cancel"
    } else {
        "↑/↓/Tab: Move | Space/Enter: Toggle or Edit | ←/→: Cycle | t: Send Test | Esc: Back"
    };
    lines.push(Line::from(Span::styled(
        footer_hint,
        Style::default().fg(Color::DarkGray),
    )));

    let inner_height = area.height.saturating_sub(2) as usize;
    let target_line = row_bottom_lines[selected].saturating_add(1);
    let scroll_y = target_line.saturating_sub(inner_height.saturating_sub(1)) as u16;

    let widget = Paragraph::new(lines)
        .scroll((scroll_y, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(" Notifications & ntfy.sh Settings "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_lifecycle_modal(frame: &mut Frame, app: &App, modal: &LifecycleModal) {
    let spinner = app.spinner_char();
    match modal {
        LifecycleModal::RestorePrompt { snapshot, selected } => {
            let preview_count = snapshot.sessions.len().min(6);
            let height = (preview_count as u16 + 11)
                .min(frame.area().height.saturating_sub(2))
                .max(12);
            let width_pct = if frame.area().width < 95 { 92 } else { 74 };
            let area = centered_rect(width_pct, height, frame.area());
            frame.render_widget(Clear, area);

            let mut lines = vec![
                Line::from(Span::styled(
                    format!(
                        "Found {} suspended session(s) from {}:",
                        snapshot.sessions.len(),
                        format_epoch_date_age(snapshot.saved_at_epoch)
                    ),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
            ];

            for entry in snapshot.sessions.iter().take(6) {
                let ws = app.store.format_display_path(&entry.workspace);
                let sess = entry
                    .session_name
                    .as_deref()
                    .or(entry.session_id.as_deref())
                    .unwrap_or("(new)");
                lines.push(Line::from(format!(
                    "  • {}  {} ({}) — {sess}",
                    entry.tool_id, ws, entry.profile
                )));
            }
            if snapshot.sessions.len() > 6 {
                lines.push(Line::from(Span::styled(
                    format!("  ... and {} more", snapshot.sessions.len() - 6),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            lines.push(Line::from(""));

            let choices = [
                ("Restore All Suspended Sessions [r/Enter]", Color::Green),
                ("Skip for Now (keep saved on disk) [n/Esc]", Color::Yellow),
                ("Discard Saved Snapshot [x]", Color::Red),
            ];
            for (idx, (label, color)) in choices.iter().enumerate() {
                let is_sel = idx == *selected;
                let marker = if is_sel { "▸ " } else { "  " };
                lines.push(Line::from(Span::styled(
                    format!("{marker}{label}"),
                    if is_sel {
                        Style::default()
                            .fg(Color::Black)
                            .bg(*color)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(*color)
                    },
                )));
            }

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan))
                        .title(" Restore Suspended Sessions "),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
        LifecycleModal::Suspending {
            total,
            completed,
            current_label,
            saving,
            errors,
            finished,
            ..
        } => {
            let height = (errors.len().min(6) as u16 + 8)
                .min(frame.area().height.saturating_sub(2))
                .max(8);
            let width_pct = if frame.area().width < 95 { 90 } else { 68 };
            let area = centered_rect(width_pct, height, frame.area());
            frame.render_widget(Clear, area);

            let title = if *saving {
                " Suspending Live Sessions "
            } else {
                " Stopping Live Containers "
            };
            let progress_text = if *finished {
                format!(
                    "Stopped {completed}/{total} container(s) with {} error(s).",
                    errors.len()
                )
            } else if *saving {
                format!("{spinner} Saving snapshot & stopping containers ({completed}/{total})...")
            } else {
                format!("{spinner} Stopping containers without saving ({completed}/{total})...")
            };

            let mut lines = vec![
                Line::from(Span::styled(
                    progress_text,
                    Style::default()
                        .fg(if errors.is_empty() {
                            Color::Yellow
                        } else {
                            Color::Red
                        })
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    format!("  Current: {current_label}"),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            for err in errors.iter().take(5) {
                lines.push(Line::from(Span::styled(
                    format!("  ! {err}"),
                    Style::default().fg(Color::Red),
                )));
            }
            if *finished {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Enter/q: Quit anyway | Esc: Return to Manager",
                    Style::default().fg(Color::DarkGray),
                )));
            }

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Yellow))
                        .title(title),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
        LifecycleModal::Restoring {
            total,
            completed,
            current_label,
            errors,
            docker_unavailable,
            finished,
            ..
        } => {
            let height = (errors.len().min(6) as u16 + 9)
                .min(frame.area().height.saturating_sub(2))
                .max(9);
            let width_pct = if frame.area().width < 95 { 92 } else { 72 };
            let area = centered_rect(width_pct, height, frame.area());
            frame.render_widget(Clear, area);

            let header = if *docker_unavailable {
                Span::styled(
                    "Docker daemon not ready — saved sessions kept on disk.",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )
            } else if *finished {
                Span::styled(
                    format!(
                        "Restore finished ({completed}/{total}, {} error(s)).",
                        errors.len()
                    ),
                    Style::default()
                        .fg(if errors.is_empty() {
                            Color::Green
                        } else {
                            Color::Yellow
                        })
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    format!("{spinner} Restoring suspended sessions ({completed}/{total})..."),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
            };

            let mut lines = vec![
                Line::from(header),
                Line::from(Span::styled(
                    format!("  Last: {current_label}"),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            for err in errors.iter().take(5) {
                lines.push(Line::from(Span::styled(
                    format!("  ! {err}"),
                    Style::default().fg(Color::Red),
                )));
            }
            if *finished {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "r: Retry Remaining | x: Discard Remaining | Enter/Esc: Close",
                    Style::default().fg(Color::DarkGray),
                )));
            }

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan))
                        .title(" Restoring Suspended Sessions "),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
        LifecycleModal::RestartSshConfirm {
            entry,
            target_enable,
            ..
        } => {
            let width_pct = if frame.area().width < 95 { 92 } else { 72 };
            let area = centered_rect(width_pct, 12, frame.area());
            frame.render_widget(Clear, area);

            let ws_disp = app.store.format_display_path(&entry.workspace);
            let (from_str, to_str, to_color) = if *target_enable {
                ("OFF", "ON", Color::Green)
            } else {
                ("ON", "OFF", Color::Red)
            };
            let sess_line = match (&entry.session_name, &entry.session_id) {
                (Some(name), Some(sid)) => Line::from(vec![
                    Span::styled("Session  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{name} ({sid}) — will resume automatically"),
                        Style::default().fg(Color::Green),
                    ),
                ]),
                (None, Some(sid)) => Line::from(vec![
                    Span::styled("Session  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{sid} — will resume automatically"),
                        Style::default().fg(Color::Green),
                    ),
                ]),
                _ => Line::from(vec![
                    Span::styled("Session  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        "No tracked session ID — container will launch a new tool session",
                        Style::default().fg(Color::Yellow),
                    ),
                ]),
            };

            let lines = vec![
                Line::from(vec![
                    Span::styled(
                        format!(
                            "Restart {}:{} with SSH Agent ",
                            entry.tool_id, entry.workspace_name
                        ),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(from_str, Style::default().fg(Color::DarkGray)),
                    Span::raw(" -> "),
                    Span::styled(
                        to_str,
                        Style::default().fg(to_color).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("?"),
                ]),
                Line::from(""),
                Line::from(format!(
                    "Workspace: {ws_disp}  (profile: {})",
                    entry.profile
                )),
                sess_line,
                Line::from(Span::styled(
                    if *target_enable {
                        "Host SSH agent socket will be mounted into the restarted container."
                    } else {
                        "SSH agent socket will NOT be mounted (full isolation)."
                    },
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Enter / y: Stop & Restart Container   |   Esc / n: Cancel",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
            ];

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Yellow))
                        .title(" Toggle SSH Agent (Restart Container) "),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
        LifecycleModal::RestartingSsh {
            label,
            target_enable,
            step,
            error,
            finished,
            ..
        } => {
            let width_pct = if frame.area().width < 95 { 90 } else { 68 };
            let area = centered_rect(width_pct, 8, frame.area());
            frame.render_widget(Clear, area);

            let state_label = if *target_enable { "ON" } else { "OFF" };
            let header = if let Some(err) = error {
                Span::styled(
                    format!("Failed to restart {label} with SSH {state_label}: {err}"),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )
            } else if *finished {
                Span::styled(
                    format!("Restarted {label} with SSH {state_label}."),
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    format!("{spinner} Restarting {label} with SSH {state_label}..."),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
            };

            let mut lines = vec![
                Line::from(header),
                Line::from(Span::styled(
                    format!("  {step}"),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            if *finished {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Enter / Esc: Dismiss",
                    Style::default().fg(Color::DarkGray),
                )));
            }

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(if error.is_some() {
                            Color::Red
                        } else {
                            Color::Cyan
                        }))
                        .title(" Restarting Container for SSH "),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
        LifecycleModal::RestartMountsConfirm {
            entry,
            original_mounts,
            next_mounts,
            ..
        } => {
            let ws_disp = app.store.format_display_path(&entry.workspace);
            let primary_name = entry
                .container_workspace_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&entry.workspace_name);
            let next_resolved =
                resolve_extra_mounts(&app.store, &entry.workspace, primary_name, next_mounts);

            let mut diff_lines: Vec<Line> = Vec::new();
            for m in next_mounts {
                let rp = resolve_path(&m.host_path);
                let disp = app.store.format_display_path(&rp);
                let dst = next_resolved
                    .iter()
                    .find(|r| r.host_path == rp)
                    .map(|r| r.container_path.as_str())
                    .unwrap_or("/workspace/extra");
                let mode = if m.read_only { "ro" } else { "rw" };
                match original_mounts
                    .iter()
                    .find(|o| resolve_path(&o.host_path) == rp)
                {
                    None => diff_lines.push(Line::from(Span::styled(
                        format!("  + {disp} -> {dst} [{mode}]"),
                        Style::default().fg(Color::Green),
                    ))),
                    Some(o) if o.read_only != m.read_only => {
                        diff_lines.push(Line::from(Span::styled(
                            format!(
                                "  ~ {disp} -> {dst} [{} -> {mode}]",
                                if o.read_only { "ro" } else { "rw" }
                            ),
                            Style::default().fg(Color::Yellow),
                        )))
                    }
                    Some(_) => {}
                }
            }
            for o in original_mounts {
                let rp = resolve_path(&o.host_path);
                if !next_mounts.iter().any(|m| resolve_path(&m.host_path) == rp) {
                    let disp = app.store.format_display_path(&rp);
                    diff_lines.push(Line::from(Span::styled(
                        format!("  - {disp} (unmount)"),
                        Style::default().fg(Color::Red),
                    )));
                }
            }

            let shown_diffs = diff_lines.len().min(5);
            let extra_overflow = diff_lines.len().saturating_sub(shown_diffs);
            let desired_h = (11 + shown_diffs + usize::from(extra_overflow > 0)) as u16;
            let max_h = frame.area().height.saturating_sub(2).max(9);
            let height = desired_h.min(max_h).max(9u16.min(max_h));
            let width_pct = if frame.area().width < 95 { 92 } else { 76 };
            let area = centered_rect(width_pct, height, frame.area());
            frame.render_widget(Clear, area);

            let sess_line = match (&entry.session_name, &entry.session_id) {
                (Some(name), Some(sid)) => Line::from(vec![
                    Span::styled("Session  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{name} ({sid}) — will resume automatically"),
                        Style::default().fg(Color::Green),
                    ),
                ]),
                (None, Some(sid)) => Line::from(vec![
                    Span::styled("Session  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{sid} — will resume automatically"),
                        Style::default().fg(Color::Green),
                    ),
                ]),
                _ => Line::from(vec![
                    Span::styled("Session  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        "No tracked session ID — container will launch a new tool session",
                        Style::default().fg(Color::Yellow),
                    ),
                ]),
            };

            let mut lines = vec![
                Line::from(Span::styled(
                    format!(
                        "Restart {}:{} with {} extra mount(s)?",
                        entry.tool_id,
                        entry.workspace_name,
                        next_mounts.len()
                    ),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(format!(
                    "Primary  : {ws_disp} [locked]  (profile: {})",
                    entry.profile
                )),
                sess_line,
            ];
            lines.extend(diff_lines.into_iter().take(shown_diffs));
            if extra_overflow > 0 {
                lines.push(Line::from(Span::styled(
                    format!("  ... and {extra_overflow} more change(s)"),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Enter / y: Save & Restart Container   |   Esc / n: Back",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Yellow))
                        .title(" Apply Extra Mounts (Restart Container) "),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
        LifecycleModal::RestartingMounts {
            label,
            next_mounts,
            step,
            error,
            finished,
            ..
        } => {
            let width_pct = if frame.area().width < 95 { 90 } else { 70 };
            let area = centered_rect(width_pct, 8, frame.area());
            frame.render_widget(Clear, area);

            let count_text = match next_mounts.len() {
                0 => "primary workspace only".to_string(),
                1 => "1 extra mount".to_string(),
                n => format!("{n} extra mounts"),
            };
            let header = if let Some(err) = error {
                Span::styled(
                    format!("Failed to restart {label} ({count_text}): {err}"),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )
            } else if *finished {
                Span::styled(
                    format!("Restarted {label} with {count_text}."),
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    format!("{spinner} Restarting {label} with {count_text}..."),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
            };

            let mut lines = vec![
                Line::from(header),
                Line::from(Span::styled(
                    format!("  {step}"),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            if *finished {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Enter / Esc: Dismiss",
                    Style::default().fg(Color::DarkGray),
                )));
            }

            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(if error.is_some() {
                            Color::Red
                        } else {
                            Color::Cyan
                        }))
                        .title(" Restarting Container for Mounts "),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, area);
        }
    }
}

fn format_image_built_date_age(status: &ImageStatus) -> Option<String> {
    let ts = status.created_at?;
    let date = ts.with_timezone(&Local).format("%Y-%m-%d");
    let age = format_relative_time(Some(ts));
    Some(format!("{date} · {age}"))
}

fn format_image_built_detail(status: &ImageStatus) -> String {
    match format_image_built_date_age(status) {
        Some(info) => format!(" ({info})"),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    #[test]
    fn format_image_built_detail_formats_date_and_relative_age() {
        let ts = Utc::now() - Duration::days(3);
        let status = ImageStatus {
            built: true,
            created_at: Some(ts),
        };
        let expected_date = ts.with_timezone(&Local).format("%Y-%m-%d").to_string();
        assert_eq!(
            format_image_built_detail(&status),
            format!(" ({expected_date} · 3d ago)")
        );

        let without_ts = ImageStatus {
            built: true,
            created_at: None,
        };
        assert_eq!(format_image_built_detail(&without_ts), "");
    }

    #[test]
    fn terminal_tab_chips_resolve_directory_profile_and_conversation_name() {
        use crate::config::ProfileStore;
        use crate::docker::RunningContainer;
        use crate::sessions::{AiSession, TokenUsage};
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let home = crate::config::resolve_path(tmp.path());
        let ws = home.join("ai-cli-in-docker");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws, Tab::Terminal);

        for idx in 0..3 {
            let mut cmd = portable_pty::CommandBuilder::new("cat");
            cmd.arg("-");
            let term = EmbeddedTerminal::spawn_command(
                idx + 1,
                format!("ctr-{idx}"),
                "claude:ai-cli-in-docker".to_string(),
                "~/ai-cli-in-docker".into(),
                if idx == 0 {
                    "work".into()
                } else {
                    "default".into()
                },
                None,
                cmd,
                24,
                80,
            )
            .unwrap();
            app.terminals.push(term);
        }

        let make_sess = |cid: &str,
                         tool: SessionTool,
                         title: Option<&str>,
                         slug: Option<&str>,
                         prompt: Option<&str>,
                         src: StateSource| AiSession {
            tool,
            session_id: format!("sid-{cid}"),
            custom_title: title.map(str::to_string),
            slug: slug.map(str::to_string),
            profile: "work".into(),
            project_dir_encoded: String::new(),
            container_cwd: Some("/workspace/ai-cli-in-docker".into()),
            workspace_name: "ai-cli-in-docker".into(),
            host_workspace: None,
            host_workspace_exists: false,
            git_branch: None,
            summary: None,
            first_prompt: prompt.map(str::to_string),
            last_prompt: None,
            message_count: 1,
            tokens: TokenUsage::default(),
            started_at: None,
            updated_at: None,
            state: SessionState::WaitingForInput,
            state_source: src,
            live_container: Some(RunningContainer {
                id: cid.into(),
                name: cid.into(),
                image: "my-claude-image".into(),
                status: "Up 1m".into(),
                tool: Some("claude".into()),
                profile: Some("work".into()),
                workspace: None,
                workspace_name: Some("ai-cli-in-docker".into()),
                session_id: Some(format!("sid-{cid}")),
                ssh_enabled: Some(false),
                extra_mounts: Vec::new(),
            }),
            recent_turns: Vec::new(),
            transcript_path: None,
        };

        let mut idle_sess = make_sess(
            "ctr-2",
            SessionTool::OpenCode,
            None,
            None,
            None,
            StateSource::Container,
        );
        idle_sess.state = SessionState::Idle;

        app.all_sessions = vec![
            make_sess(
                "ctr-0",
                SessionTool::Claude,
                Some("2-line-tabs"),
                Some("auto-slug"),
                Some("first prompt"),
                StateSource::Transcript,
            ),
            make_sess(
                "ctr-1",
                SessionTool::Codex,
                None,
                None,
                Some("Fix   auth\nbug"),
                StateSource::Transcript,
            ),
            idle_sess,
        ];

        let (chips, ov_left, ov_right) = build_terminal_tab_chips(&app, 0, 120);
        assert!(!ov_left && !ov_right);
        assert_eq!(chips.len(), 3);

        // Line 1: directory name, Line 2: conversation name, Line 3: [profile] / tool · status
        assert!(chips[0].line1_raw.contains("1: ai-cli-in-docker"));
        assert!(chips[0].line2_raw.contains("2-line-tabs"));
        assert!(chips[0].line3_raw.contains("[work] / claude · READY"));
        assert_eq!(chips[0].badge_color, Color::Green);

        assert!(chips[1].line2_raw.contains("Fix auth bug"));
        assert!(chips[1].line3_raw.contains("[default] / codex · READY"));
        assert_eq!(chips[1].badge_color, Color::Green);

        assert!(chips[2].line2_raw.contains("(new)"));
        assert!(chips[2].line3_raw.contains("[default] / opencode · LIVE"));
        assert_eq!(chips[2].badge_color, Color::Gray);

        for chip in &chips {
            let l1 = fit_cell_text(&chip.line1_raw, chip.rendered_width);
            let l2 = fit_cell_text(&chip.line2_raw, chip.rendered_width);
            let l3 = fit_cell_text(&chip.line3_raw, chip.rendered_width);
            assert_eq!(l1.chars().count(), chip.rendered_width);
            assert_eq!(l2.chars().count(), chip.rendered_width);
            assert_eq!(l3.chars().count(), chip.rendered_width);
        }

        // Narrow terminal width activates overflow window keeping active tab (idx 2) visible
        let (windowed, wl, wr) = build_terminal_tab_chips(&app, 2, 42);
        assert!(wl);
        assert!(!wr);
        assert!(windowed
            .iter()
            .any(|c| c.is_active && c.line3_raw.contains("opencode")));
    }

    fn buffer_text(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn buffer_row_text(
        terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
        row: u16,
    ) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for x in 0..buf.area.width {
            out.push_str(buf[(x, row)].symbol());
        }
        out
    }

    #[test]
    fn help_modal_renders_cleanly_at_wide_standard_and_tiny_sizes() {
        use crate::config::ProfileStore;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store, tmp.path().to_path_buf(), Tab::Sessions);
        app.open_help_modal(Tab::Sessions);

        for (w, h) in [(120u16, 40u16), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("Keyboard Shortcuts"),
                "{w}x{h} missing modal title:\n{text}"
            );
            assert!(
                text.contains("Tab 2 · AI Sessions") && text.contains("[current]"),
                "{w}x{h} missing focused tab section:\n{text}"
            );
            assert!(
                text.contains("?/Esc/q: Close"),
                "{w}x{h} missing pinned close hint:\n{text}"
            );
        }
    }

    #[test]
    fn manager_and_terminal_footers_never_clip_help_or_quit_at_80_and_100_cols() {
        use crate::config::ProfileStore;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());

        for tab in [Tab::Launch, Tab::Sessions, Tab::Workspaces] {
            let app = App::new(store.clone(), tmp.path().to_path_buf(), tab);
            for w in [80u16, 100u16] {
                let backend = TestBackend::new(w, 24);
                let mut terminal = Terminal::new(backend).unwrap();
                terminal.draw(|f| render(f, &app)).unwrap();
                let last_row = buffer_row_text(&terminal, 23);
                assert!(
                    last_row.contains("?: Help"),
                    "tab={tab:?} w={w} clipped ?: Help: '{last_row}'"
                );
                assert!(
                    last_row.contains("q: Quit"),
                    "tab={tab:?} w={w} clipped q: Quit: '{last_row}'"
                );
                assert!(
                    last_row.contains("[SSH:"),
                    "tab={tab:?} w={w} clipped SSH badge: '{last_row}'"
                );
            }
        }

        // Active Tab 4 footer keeps Manager pill, F1: Help, and SSH badge at 80 & 100 cols
        let mut app = App::new(store, tmp.path().to_path_buf(), Tab::Terminal);
        let mut cmd = portable_pty::CommandBuilder::new("cat");
        cmd.arg("-");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-footer".into(),
            "claude:repo".into(),
            "~/repo".into(),
            "default".into(),
            None,
            cmd,
            20,
            80,
        )
        .unwrap();
        app.terminals.push(term);

        for w in [80u16, 100u16] {
            let backend = TestBackend::new(w, 24);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let last_row = buffer_row_text(&terminal, 23);
            assert!(
                last_row.contains("F12/Ctrl+\\: Manager"),
                "tab4 w={w} missing Manager pill: '{last_row}'"
            );
            assert!(
                last_row.contains("F1: Help"),
                "tab4 w={w} clipped F1: Help: '{last_row}'"
            );
            assert!(
                last_row.contains("[SSH:"),
                "tab4 w={w} clipped SSH badge: '{last_row}'"
            );
        }

        // Also verify Manager & Tab 4 footers never clip Help/Quit/SSH when [+2 DIRS] badge is active
        let ws = tmp.path().join("ws-extra");
        let e1 = tmp.path().join("extra-a");
        let e2 = tmp.path().join("extra-b");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&e1).unwrap();
        std::fs::create_dir_all(&e2).unwrap();
        let store2 = ProfileStore::with_home(tmp.path().to_path_buf());
        store2
            .set_project_extra_mounts(
                &ws,
                &[
                    crate::config::ExtraMount {
                        host_path: e1.clone(),
                        read_only: false,
                    },
                    crate::config::ExtraMount {
                        host_path: e2.clone(),
                        read_only: true,
                    },
                ],
            )
            .unwrap();
        let app_mgr = App::new(store2.clone(), ws.clone(), Tab::Launch);
        for w in [80u16, 100u16] {
            let backend = TestBackend::new(w, 24);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app_mgr)).unwrap();
            let last_row = buffer_row_text(&terminal, 23);
            assert!(
                last_row.contains("?: Help")
                    && last_row.contains("q: Quit")
                    && last_row.contains("[+2 DIRS]")
                    && last_row.contains("[SSH:"),
                "manager w={w} clipped badges/hints: '{last_row}'"
            );
        }
    }

    #[test]
    fn mounts_modal_and_confirm_render_cleanly_at_wide_standard_and_tiny_sizes() {
        use crate::config::{ExtraMount, ProfileStore, SuspendedSession};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("my-app");
        let shared = home.join("shared-lib");
        let missing = home.join("deleted-dir");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&shared).unwrap();

        let store = ProfileStore::with_home(home);
        store
            .set_project_extra_mounts(
                &ws,
                &[
                    ExtraMount {
                        host_path: shared.clone(),
                        read_only: true,
                    },
                    ExtraMount {
                        host_path: missing.clone(),
                        read_only: false,
                    },
                ],
            )
            .unwrap();

        let mut app = App::new(store, ws.clone(), Tab::Launch);
        app.open_mounts_modal_for_workspace(ws.clone());

        for (w, h) in [(120u16, 40u16), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("Mounted Directories"),
                "{w}x{h} missing modal title:\n{text}"
            );
            assert!(
                text.contains("[LOCKED]"),
                "{w}x{h} missing locked primary row:\n{text}"
            );
            assert!(
                text.contains("Esc: Close"),
                "{w}x{h} missing pinned footer close hint:\n{text}"
            );
        }

        // Render RestartMountsConfirm cleanly across all 3 sizes
        app.mounts_modal = None;
        app.lifecycle_modal = Some(LifecycleModal::RestartMountsConfirm {
            terminal_idx: Some(0),
            entry: SuspendedSession {
                container_id: "ctr-1".into(),
                container_name: "ai-claude-my-app".into(),
                tool_id: "claude-auto".into(),
                profile: "default".into(),
                workspace: ws,
                workspace_name: "my-app".into(),
                container_workspace_name: Some("my-app".into()),
                session_id: Some("sess-42".into()),
                session_name: Some("feat-mounts".into()),
                ssh_agent_enabled: false,
                extra_mounts: Vec::new(),
                was_attached_in_terminal: true,
                was_active_terminal: true,
            },
            original_mounts: Vec::new(),
            next_mounts: vec![ExtraMount {
                host_path: shared,
                read_only: true,
            }],
        });

        for (w, h) in [(120u16, 40u16), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("Apply Extra Mounts"),
                "{w}x{h} missing confirm title:\n{text}"
            );
            assert!(
                text.contains("sess-42"),
                "{w}x{h} missing resumed session info:\n{text}"
            );
        }
    }

    #[test]
    fn render_terminal_copy_flash_and_native_selection_across_viewports() {
        use crate::config::ProfileStore;
        use crate::tui::clipboard::ClipboardCopyFeedback;
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        use portable_pty::CommandBuilder;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let ws = tmp.path().join("demo");
        std::fs::create_dir_all(&ws).unwrap();
        let mut app = App::new(store, ws, Tab::Terminal);

        let mut cmd = CommandBuilder::new("cat");
        cmd.arg("-");
        let mut term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-copy-ui".into(),
            "claude:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd,
            20,
            80,
        )
        .unwrap();
        {
            let mut p = term.parser.lock().unwrap();
            p.process(b"Hello clipboard world\r\nSecond line");
        }
        // Start an active native drag selection across "Hello" on row 0 (viewport starts at y = 3)
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: TAB4_TOP_BAR_HEIGHT,
                modifiers: KeyModifiers::NONE,
            },
            0,
            TAB4_TOP_BAR_HEIGHT,
            80,
            20,
        );
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: 4,
                row: TAB4_TOP_BAR_HEIGHT,
                modifiers: KeyModifiers::NONE,
            },
            0,
            TAB4_TOP_BAR_HEIGHT,
            80,
            20,
        );
        app.terminals.push(term);

        app.apply_clipboard_feedback(ClipboardCopyFeedback {
            char_count: 42,
            line_count: 1,
            error: None,
            osc52_passthrough: None,
        });

        for (w, h) in [(120u16, 40u16), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("[COPIED 42c]"),
                "{w}x{h} missing copy flash pill:\n{text}"
            );
            // Selected cells at row TAB4_TOP_BAR_HEIGHT, cols 0..=4 should use cyan selection bg
            let buf = terminal.backend().buffer();
            for col in 0..=4 {
                assert_eq!(
                    buf[(col, TAB4_TOP_BAR_HEIGHT)].bg,
                    Color::Cyan,
                    "{w}x{h} expected selection highlight at col {col}"
                );
            }
            assert_ne!(buf[(5, TAB4_TOP_BAR_HEIGHT)].bg, Color::Cyan);
        }

        // Error pill also renders cleanly on narrow viewports
        app.apply_clipboard_feedback(ClipboardCopyFeedback {
            char_count: 12,
            line_count: 1,
            error: Some("pbcopy failed".into()),
            osc52_passthrough: None,
        });
        let backend = TestBackend::new(50, 14);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("[COPY ERR]"),
            "50x14 missing copy error pill:\n{text}"
        );
    }

    #[test]
    fn dir_picker_and_new_folder_draft_render_cleanly_across_viewports() {
        use crate::config::ProfileStore;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("projects");
        std::fs::create_dir_all(ws.join("alpha")).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws, Tab::Launch);

        // Open workspace prompt ('w') -> visual directory browser ('Ctrl+B')
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));

        for (w, h) in [(120u16, 40u16), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("Browse Workspace Folder"),
                "{w}x{h} missing browse title:\n{text}"
            );
            assert!(
                text.contains("+ New folder..."),
                "{w}x{h} missing New folder row:\n{text}"
            );
            assert!(
                text.contains("Esc: Back"),
                "{w}x{h} missing pinned Esc: Back footer:\n{text}"
            );
            if w >= 80 {
                assert!(
                    text.contains("Ctrl+N: New Dir"),
                    "{w}x{h} missing Ctrl+N footer hint:\n{text}"
                );
            }
        }

        // Open inline New Folder draft ('Ctrl+N'), trigger validation error, then type valid name
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        for (w, h) in [(120u16, 40u16), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("Create New Folder"),
                "{w}x{h} missing Create New Folder title:\n{text}"
            );
            assert!(
                text.contains("New Dir :"),
                "{w}x{h} missing New Dir prompt:\n{text}"
            );
            assert!(
                text.contains("Error: Folder name cannot be empty."),
                "{w}x{h} missing validation error:\n{text}"
            );
            assert!(
                text.contains("Enter: Create"),
                "{w}x{h} missing Enter: Create footer:\n{text}"
            );
            assert!(
                text.contains("Esc: Cancel"),
                "{w}x{h} missing pinned Esc: Cancel footer:\n{text}"
            );
        }

        // Create folder -> returns to DirPromptModal with created hint
        for ch in "new-ws".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        for (w, h) in [(120u16, 40u16), (80, 24)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("~/projects/new-ws"),
                "{w}x{h} missing created path in prompt:\n{text}"
            );
            assert!(
                text.contains("Folder created"),
                "{w}x{h} missing created hint in prompt:\n{text}"
            );
        }

        // SelectRepoDir hides New folder row and Ctrl+N hint
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Browse for Repository Folder"));
        assert!(!text.contains("+ New folder..."));
        assert!(!text.contains("Ctrl+N: New Dir"));
    }
}
