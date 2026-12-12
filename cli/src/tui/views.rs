use crate::sessions::{format_relative_time, SessionState, SessionTool};
use crate::tui::{App, Tab, WorkspacePane};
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
            Span::raw("  Claude Hooks : "),
            if app.active_profile_hooks_installed {
                Span::styled(
                    "Active (real-time permission & tool tracking)",
                    Style::default().fg(Color::Green),
                )
            } else {
                Span::styled(
                    "Not installed (press 'h' to enable)",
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

    // Top: Two-line Sessions List (Line 1: Live + State + Full Workspace + meta, Line 2: Session Name + Prompt)
    let list_items: Vec<ListItem> = sessions
        .iter()
        .map(|s| {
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
                SessionState::Idle | SessionState::Ended => Style::default().fg(Color::DarkGray),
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

            let state_span = Span::styled(format!("[{}]", s.state.short_label()), state_style);
            let full_workspace = s.display_workspace_full(&app.store);
            let branch = s.git_branch.as_deref().unwrap_or("-");
            let updated = format_relative_time(s.updated_at);

            let line1 = Line::from(vec![
                live_span,
                tool_span,
                Span::raw(" "),
                state_span,
                Span::raw(" "),
                Span::styled(
                    full_workspace,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "  ({} · {} · {} tok · {})",
                        s.profile,
                        branch,
                        s.tokens.format_compact(),
                        updated
                    ),
                    Style::default().fg(Color::DarkGray),
                ),
            ]);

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
                Span::raw("   "),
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
        })
        .collect();

    let mut list_state = ListState::default();
    if !sessions.is_empty() {
        list_state.select(Some(app.sessions_selected.min(sessions.len() - 1)));
    }

    let title = format!(
        " Tracked AI Sessions [Filter: {} | Tool: {}] ({} shown / {} total) ",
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

    // Bottom: Selected Session Inspector
    if let Some(sess) = sessions.get(app.sessions_selected) {
        let inspector_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
            .split(rows[1]);

        let ws_host = sess.display_workspace_full(&app.store);

        let container_line = match &sess.live_container {
            Some(c) => format!("{} ({}, {})", c.id, c.name, c.status),
            None => "None (historical — press Enter to resume)".to_string(),
        };

        let source_label = sess.state_source.long_label();

        let name_label = match (&sess.custom_title, &sess.slug) {
            (Some(custom), Some(slug)) => format!("{custom} (slug: {slug})"),
            (Some(custom), None) => custom.clone(),
            (None, Some(slug)) => format!("{slug} (auto)"),
            (None, None) => "(unnamed)".to_string(),
        };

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
            Line::from(vec![
                Span::styled("Workspace  : ", Style::default().fg(Color::Cyan)),
                Span::raw(ws_host),
            ]),
            Line::from(vec![
                Span::styled("Container  : ", Style::default().fg(Color::Cyan)),
                Span::raw(container_line),
            ]),
            Line::from(vec![
                Span::styled("Tracking   : ", Style::default().fg(Color::Cyan)),
                Span::raw(source_label),
            ]),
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
    } else {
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

fn render_workspaces_tab(frame: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(65), Constraint::Percentage(35)])
        .split(area);

    let recents_focused = app.workspace_pane == WorkspacePane::Recents;

    let recent_items: Vec<ListItem> = if app.recents.is_empty() {
        vec![ListItem::new(Span::styled(
            "  No recent projects recorded yet.",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.recents
            .iter()
            .map(|p| {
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
                let display = app.store.format_display_path(&p.path);
                ListItem::new(Line::from(format!(
                    "  {display} [{}]{tool}{ssh}{active}",
                    p.profile
                )))
            })
            .collect()
    };

    let mut recents_state = ListState::default();
    if !app.recents.is_empty() {
        recents_state.select(Some(app.recents_selected));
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
                .title(format!(" Recent Projects ({}) ", app.recents.len())),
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
            let active = if name == &app.active_profile {
                " (Active)"
            } else {
                ""
            };
            ListItem::new(Line::from(format!("  {name}{active}")))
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
                .title(format!(" Profiles ({}) — 'n' new ", app.profiles.len())),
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
            "↑/↓: Select | Enter: Resume/Attach | A/D: Claude Auto/Danger | a: Attach tmux | x: Stop | f: Filter | t: Tool | h: Hooks | r: Refresh | q: Quit"
        }
        Tab::Workspaces => {
            "←/→/Space: Switch Pane | ↑/↓: Move | Enter: Activate | n: New Profile | Tab/1-3: Tabs | q: Quit"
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
        Line::from(Span::styled(
            format!("> {input}_"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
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
