use crate::sessions::{format_relative_time, SessionState, SessionTool};
use crate::tui::dir_picker::{DirPicker, DirPickerEntry};
use crate::tui::grouping::{
    format_tokens_compact, RecentGroupBy, RecentRow, SessionGroupBy, SessionRow,
};
use crate::tui::{App, ResumeInDirModal, Tab, WorkspacePane};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap,
};
use ratatui::Frame;

pub fn render(frame: &mut Frame, app: &App) {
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
    }

    render_footer(frame, app, chunks[2]);

    if let Some(input) = &app.creating_profile_input {
        render_create_profile_modal(frame, input);
    } else if let Some(modal) = &app.resume_in_dir_modal {
        render_resume_in_dir_modal(frame, app, modal);
    }
}

fn render_header(frame: &mut Frame, app: &App, area: Rect) {
    let live_count = app.all_sessions.iter().filter(|s| s.is_live()).count();
    let perm_count = app
        .all_sessions
        .iter()
        .filter(|s| s.is_live() && matches!(s.state, SessionState::WaitingPermission { .. }))
        .count();

    let sessions_title = if perm_count > 0 {
        format!(" 2: AI Sessions ({live_count} live, {perm_count} PERM!) ")
    } else if live_count > 0 {
        format!(" 2: AI Sessions ({live_count} live) ")
    } else {
        format!(" 2: AI Sessions ({}) ", app.all_sessions.len())
    };

    let titles = vec![
        Line::from(" 1: Launch "),
        Line::from(sessions_title),
        Line::from(" 3: Workspaces & Profiles "),
    ];

    let ws_display = app.store.format_display_path(&app.active_workspace);
    let header_title = format!(
        " AI CLI in Docker  |  Profile: {}  |  Workspace: {} ",
        app.active_profile, ws_display
    );

    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(Span::styled(
                    header_title,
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
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(area);

    // Left: Launch actions
    let items: Vec<ListItem> = app
        .launch_items()
        .into_iter()
        .map(|it| ListItem::new(Line::from(format!("  {}", it.label))))
        .collect();

    let mut list_state = ListState::default();
    list_state.select(Some(app.launch_selected));

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Quick Launch & Settings "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");

    frame.render_stateful_widget(list, cols[0], &mut list_state);

    // Right: split between Image Statuses and Running Containers
    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(6)])
        .split(cols[1]);

    let status_badge = |built: bool| -> Span<'static> {
        if built {
            Span::styled("Built", Style::default().fg(Color::Green))
        } else {
            Span::styled("Not Built", Style::default().fg(Color::Red))
        }
    };

    let image_lines = vec![
        Line::from(vec![
            Span::raw("  Claude Code  : "),
            status_badge(app.image_statuses.claude),
        ]),
        Line::from(vec![
            Span::raw("  Antigravity  : "),
            status_badge(app.image_statuses.antigravity),
        ]),
        Line::from(vec![
            Span::raw("  OpenAI Codex : "),
            status_badge(app.image_statuses.codex),
        ]),
        Line::from(vec![
            Span::raw("  OpenCode     : "),
            status_badge(app.image_statuses.opencode),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::raw(format!("  Claude Hooks ({}): ", app.active_profile)),
            if app.active_profile_hooks_installed {
                Span::styled(
                    format!(
                        "Active ({}/{} profiles)",
                        app.hooks_enabled_count(),
                        app.profiles.len().max(1)
                    ),
                    Style::default().fg(Color::Green),
                )
            } else {
                Span::styled(
                    format!(
                        "Off ({}/{} profiles — 'h' to enable)",
                        app.hooks_enabled_count(),
                        app.profiles.len().max(1)
                    ),
                    Style::default().fg(Color::Yellow),
                )
            },
        ]),
    ];

    let images_panel = Paragraph::new(image_lines)
        .block(Block::default().borders(Borders::ALL).title(" Environment "))
        .wrap(Wrap { trim: true });
    frame.render_widget(images_panel, right_rows[0]);

    // Running containers panel
    let container_items: Vec<ListItem> = if app.running_containers.is_empty() {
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

    let containers_panel = List::new(container_items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" Running Containers ({}) ", app.running_containers.len())),
    );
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
                    Style::default()
                        .fg(tool_color)
                        .add_modifier(Modifier::BOLD),
                );

                let state_span =
                    Span::styled(format!("[{}]", s.state.short_label()), state_style);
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

    let title = format!(
        " Tracked AI Sessions [Group: {} | Filter: {} | Tool: {}] ({} shown / {} total) ",
        app.session_group_by.label(),
        app.session_filter.label(),
        SessionTool::filter_label(app.tool_filter),
        sessions.len(),
        app.all_sessions.len()
    );

    let list = List::new(list_items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(Style::default().bg(Color::DarkGray))
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(list, rows[0], &mut list_state);

    // Bottom: Selected Session Inspector or Group Summary
    match session_rows.get(app.sessions_selected) {
        Some(SessionRow::Session(sess)) => {
        let inspector_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
            .split(rows[1]);

        let ws_host = sess.display_workspace_full(&app.store);

        let container_line = match &sess.live_container {
            Some(c) => format!("{} ({}, {})", c.id, c.name, c.status),
            None if sess.has_missing_host_dir() => {
                "None (historical — missing host dir; Enter to resume in another dir)".to_string()
            }
            None => "None (historical — press Enter to resume, 'w' for another dir)".to_string(),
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
                    Style::default()
                        .fg(Color::Red)
                        .add_modifier(Modifier::BOLD),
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
                        Span::styled(tag, Style::default().fg(color).add_modifier(Modifier::BOLD)),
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
                        Style::default()
                            .fg(Color::Red)
                            .add_modifier(Modifier::BOLD),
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
                "Loading AI sessions and running Docker containers..."
            } else {
                "No AI sessions found matching these filters.\n\
                 Launch a tool from Tab 1, or press 'f' / 't' to cycle filters."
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

fn render_workspaces_tab(frame: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(65), Constraint::Percentage(35)])
        .split(area);

    let recents_focused = app.workspace_pane == WorkspacePane::Recents;

    let recent_rows = app.recent_rows();
    let recent_is_grouped = app.recent_group_by != RecentGroupBy::Flat;
    let recent_by_profile = app.recent_group_by == RecentGroupBy::Profile;
    let recent_by_parent = app.recent_group_by == RecentGroupBy::ParentDir;

    let recent_items: Vec<ListItem> = if recent_rows.is_empty() {
        vec![ListItem::new(Span::styled(
            "  No recent projects recorded yet.",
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
                    ListItem::new(Line::from(format!(
                        "{indent}{display}{profile_part}{tool}{ssh}{active}"
                    )))
                }
            })
            .collect()
    };

    let mut recents_state = ListState::default();
    if !recent_rows.is_empty() {
        recents_state.select(Some(app.recents_selected.min(recent_rows.len() - 1)));
    }

    let recents_list = List::new(recent_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(if recents_focused {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default().fg(Color::DarkGray)
                })
                .title(format!(
                    " Recent Projects ({}) [Group: {}] ",
                    app.recents.len(),
                    app.recent_group_by.label()
                )),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    frame.render_stateful_widget(recents_list, cols[0], &mut recents_state);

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
    frame.render_stateful_widget(profiles_list, cols[1], &mut profiles_state);
}

fn render_footer(frame: &mut Frame, app: &App, area: Rect) {
    let help = match app.tab {
        Tab::Launch => {
            "↑/↓: Move | Enter: Run | s: SSH Toggle | h: Hooks Toggle | Tab/1-3: Tabs | r: Refresh | q: Quit"
        }
        Tab::Sessions => {
            "↑/↓: Select | Enter: Resume/Fold | w: Resume in Dir | g: Group | z: Fold All | f: Filter | t: Tool | a: Attach | x: Stop | h: Hooks | q: Quit"
        }
        Tab::Workspaces => {
            "←/→/Space: Pane/Fold | ↑/↓: Move | Enter: Activate/Fold | g: Group | z: Fold All | n: New Profile | H: Hooks | Tab/1-3: Tabs | q: Quit"
        }
    };

    let status_line = match &app.status_message {
        Some(msg) => {
            if app.is_refreshing {
                Line::from(vec![
                    Span::styled(msg.clone(), Style::default().fg(Color::Yellow)),
                    Span::styled("  (refreshing...)", Style::default().fg(Color::DarkGray)),
                ])
            } else {
                Line::from(Span::styled(msg.clone(), Style::default().fg(Color::Yellow)))
            }
        }
        None => {
            let text = if !app.initial_load_done {
                "Loading sessions & containers in background..."
            } else if app.is_refreshing {
                "Auto-refreshing in background (1.5s) · syncing..."
            } else {
                "Auto-refreshing in background (1.5s)"
            };
            Line::from(Span::styled(text, Style::default().fg(Color::DarkGray)))
        }
    };

    let footer = Paragraph::new(vec![
        status_line,
        Line::from(Span::styled(help, Style::default().fg(Color::Cyan))),
    ]);
    frame.render_widget(footer, area);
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

fn render_resume_in_dir_modal(frame: &mut Frame, app: &App, modal: &ResumeInDirModal) {
    if let Some(picker) = &modal.dir_picker {
        render_dir_picker_modal(frame, app, modal, picker);
        return;
    }

    let max_suggestions = 5usize;
    let shown_suggestions = modal.suggestions.len().min(max_suggestions);
    // Base rows (reason, session, input label + box line, mount, status/confirm, help, spacing, borders) + suggestions
    let desired_height = (12 + if shown_suggestions > 0 { shown_suggestions + 2 } else { 0 }) as u16;
    let height = desired_height.min(frame.area().height.saturating_sub(2)).max(10);
    let width_pct = if frame.area().width < 90 { 90 } else { 74 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let mount_preview = match app.expand_user_path(&modal.input) {
        Some(target) => {
            let host_disp = app.store.format_display_path(&target);
            let container_name = modal
                .container_workspace_name
                .clone()
                .unwrap_or_else(|| app.store.unique_workspace_name(&target));
            format!("{host_disp}  ->  /workspace/{container_name}")
        }
        None => "(type a host directory path, or press Ctrl+B to browse)".to_string(),
    };

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            modal.reason.clone(),
            Style::default().fg(Color::White),
        )),
        Line::from(vec![
            Span::styled("Session : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                format!("[{}] {}", modal.session_tool.badge(), modal.session_name),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  (profile: {})", modal.profile),
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("Host Dir ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            Span::styled(
                "(editable — type any path, Tab: complete, Ctrl+B: browse folders):",
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        Line::from(vec![
            Span::styled("  > ", Style::default().fg(Color::Yellow)),
            Span::styled(
                modal.input.clone(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(Color::Yellow)),
        ]),
        Line::from(vec![
            Span::styled("Mount   : ", Style::default().fg(Color::Cyan)),
            Span::styled(mount_preview, Style::default().fg(Color::Green)),
        ]),
    ];

    if let Some(err) = &modal.error {
        lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(create_path) = &modal.confirm_create_path {
        lines.push(Line::from(Span::styled(
            format!(
                "Directory '{}' does not exist. Press Enter again to create it & resume.",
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

        // Keep highlighted suggestion visible within the 5-item window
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

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Enter: Resume | ↑/↓: Recents | Tab: Complete | Ctrl+B: Browse Dirs | Ctrl+U: Clear | Esc: Cancel",
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(format!(" Resume {} in Host Directory ", modal.tool.display_name())),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_dir_picker_modal(
    frame: &mut Frame,
    app: &App,
    modal: &ResumeInDirModal,
    picker: &DirPicker,
) {
    let entries = picker.visible_entries();
    let max_rows = frame
        .area()
        .height
        .saturating_sub(13)
        .clamp(5, 12) as usize;
    let height = (max_rows + 9)
        .min(frame.area().height.saturating_sub(2) as usize)
        .max(11) as u16;
    let width_pct = if frame.area().width < 90 { 90 } else { 76 };
    let area = centered_rect(width_pct, height, frame.area());
    frame.render_widget(Clear, area);

    let current_disp = app.store.format_display_path(&picker.current_dir);
    let highlighted_path = picker.pick_highlighted();
    let highlighted_disp = app.store.format_display_path(&highlighted_path);
    let container_name = modal
        .container_workspace_name
        .clone()
        .unwrap_or_else(|| app.store.unique_workspace_name(&highlighted_path));

    let pos_label = if entries.is_empty() {
        "0/0".to_string()
    } else {
        format!("{}/{}", picker.selected + 1, entries.len())
    };
    let hidden_label = if picker.show_hidden { "on" } else { "off" };

    let filter_line = if picker.filter.is_empty() {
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
        filter_line,
        Line::from(vec![
            Span::styled("Mount   : ", Style::default().fg(Color::Cyan)),
            Span::styled(
                format!("{highlighted_disp}  ->  /workspace/{container_name}"),
                Style::default().fg(Color::Green),
            ),
        ]),
    ];

    if let Some(err) = &picker.read_error {
        lines.push(Line::from(Span::styled(
            err.clone(),
            Style::default().fg(Color::Red),
        )));
    } else {
        lines.push(Line::from(""));
    }

    let start = picker.selected.saturating_sub(max_rows.saturating_sub(1));
    for (offset, entry) in entries.iter().skip(start).take(max_rows).enumerate() {
        let idx = start + offset;
        let is_sel = idx == picker.selected;
        let marker = if is_sel { "▸ " } else { "  " };
        let label = match entry {
            DirPickerEntry::UseCurrent => format!("{marker}✓ .  (use current directory)"),
            DirPickerEntry::Parent => format!("{marker}← .. (parent directory)"),
            DirPickerEntry::Subdir { name, .. } => format!("{marker}  {name}/"),
        };
        let style = if is_sel {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            match entry {
                DirPickerEntry::UseCurrent => Style::default().fg(Color::Green),
                DirPickerEntry::Parent => Style::default().fg(Color::Yellow),
                DirPickerEntry::Subdir { .. } => Style::default().fg(Color::Gray),
            }
        };
        lines.push(Line::from(Span::styled(label, style)));
    }

    // Pad remaining list rows so footer stays anchored at bottom of modal
    let rendered_rows = entries.len().saturating_sub(start).min(max_rows);
    for _ in rendered_rows..max_rows {
        lines.push(Line::from(""));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "↑/↓: Move | Enter/→: Open | ←: Parent | Space: Pick Dir | Ctrl+H: Hidden | Esc: Back",
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!(
                    " Browse Host Directory — {} ",
                    modal.tool.display_name()
                )),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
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
