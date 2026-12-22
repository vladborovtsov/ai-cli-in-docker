use crate::config::{ProfileStore, RecentProject};
use crate::sessions::{AiSession, SessionState, SessionTool};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionGroupBy {
    Workspace,
    Profile,
    Tool,
    Flat,
}

impl SessionGroupBy {
    pub fn next(self) -> Self {
        match self {
            Self::Workspace => Self::Profile,
            Self::Profile => Self::Tool,
            Self::Tool => Self::Flat,
            Self::Flat => Self::Workspace,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace",
            Self::Profile => "Profile",
            Self::Tool => "Tool",
            Self::Flat => "Flat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecentGroupBy {
    Profile,
    ParentDir,
    Flat,
}

impl RecentGroupBy {
    pub fn next(self) -> Self {
        match self {
            Self::Profile => Self::ParentDir,
            Self::ParentDir => Self::Flat,
            Self::Flat => Self::Profile,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::ParentDir => "Parent Dir",
            Self::Flat => "Flat",
        }
    }
}

#[derive(Debug, Clone)]
pub enum SessionRow<'a> {
    GroupHeader {
        key: String,
        title: String,
        count: usize,
        live_count: usize,
        perm_count: usize,
        missing_host: bool,
        collapsed: bool,
        total_tokens: u64,
        tools: Vec<(SessionTool, usize)>,
    },
    Session(&'a AiSession),
}

#[derive(Debug, Clone)]
pub enum RecentRow<'a> {
    GroupHeader {
        key: String,
        title: String,
        count: usize,
        is_active_profile: bool,
        has_hooks: Option<bool>,
        collapsed: bool,
    },
    Project(&'a RecentProject),
}

struct SessionGroupBucket<'a> {
    key: String,
    title: String,
    items: Vec<&'a AiSession>,
}

/// Projects already-sorted `filtered_sessions` into a flat list of collapsible group headers + sessions.
/// Group order inherits the priority order of `filtered_sessions` (PERM groups first, then live, then recent).
pub fn build_session_rows<'a>(
    sessions: &[&'a AiSession],
    store: &ProfileStore,
    group_by: SessionGroupBy,
    collapsed_keys: &HashSet<String>,
) -> Vec<SessionRow<'a>> {
    if group_by == SessionGroupBy::Flat {
        return sessions.iter().copied().map(SessionRow::Session).collect();
    }

    let mut buckets: Vec<SessionGroupBucket<'a>> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for &s in sessions {
        let (key, title) = session_group_key_and_title(s, store, group_by);
        if let Some(&idx) = index_by_key.get(&key) {
            buckets[idx].items.push(s);
        } else {
            let idx = buckets.len();
            index_by_key.insert(key.clone(), idx);
            buckets.push(SessionGroupBucket {
                key,
                title,
                items: vec![s],
            });
        }
    }

    let mut rows = Vec::with_capacity(sessions.len() + buckets.len());
    for bucket in buckets {
        let collapsed = collapsed_keys.contains(&bucket.key);
        let count = bucket.items.len();
        let live_count = bucket.items.iter().filter(|s| s.is_live()).count();
        let perm_count = bucket
            .items
            .iter()
            .filter(|s| s.is_live() && matches!(s.state, SessionState::WaitingPermission { .. }))
            .count();
        let missing_host = group_by == SessionGroupBy::Workspace
            && bucket.items.iter().all(|s| s.has_missing_host_dir());
        let total_tokens: u64 = bucket.items.iter().map(|s| s.tokens.total()).sum();

        let mut tool_counts: Vec<(SessionTool, usize)> = Vec::new();
        for tool in [
            SessionTool::Claude,
            SessionTool::Codex,
            SessionTool::OpenCode,
            SessionTool::Antigravity,
        ] {
            let c = bucket.items.iter().filter(|s| s.tool == tool).count();
            if c > 0 {
                tool_counts.push((tool, c));
            }
        }

        rows.push(SessionRow::GroupHeader {
            key: bucket.key,
            title: bucket.title,
            count,
            live_count,
            perm_count,
            missing_host,
            collapsed,
            total_tokens,
            tools: tool_counts,
        });

        if !collapsed {
            for s in bucket.items {
                rows.push(SessionRow::Session(s));
            }
        }
    }

    rows
}

pub fn all_session_group_keys(
    sessions: &[&AiSession],
    store: &ProfileStore,
    group_by: SessionGroupBy,
) -> Vec<String> {
    if group_by == SessionGroupBy::Flat {
        return Vec::new();
    }
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for &s in sessions {
        let (key, _) = session_group_key_and_title(s, store, group_by);
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

pub fn session_group_key_and_title(
    s: &AiSession,
    store: &ProfileStore,
    group_by: SessionGroupBy,
) -> (String, String) {
    match group_by {
        SessionGroupBy::Workspace => {
            let ws = s.display_workspace_full(store);
            (ws.clone(), ws)
        }
        SessionGroupBy::Profile => (s.profile.clone(), s.profile.clone()),
        SessionGroupBy::Tool => (
            s.tool.badge().to_string(),
            s.tool.display_name().to_string(),
        ),
        SessionGroupBy::Flat => (String::new(), String::new()),
    }
}

/// Finds the index of the enclosing `SessionRow::GroupHeader` for a row at `idx` (or `None` if Flat/header).
pub fn parent_session_header_index(rows: &[SessionRow<'_>], idx: usize) -> Option<usize> {
    if !matches!(rows.get(idx), Some(SessionRow::Session(_))) {
        return None;
    }
    (0..idx)
        .rev()
        .find(|&i| matches!(rows[i], SessionRow::GroupHeader { .. }))
}

struct RecentGroupBucket<'a> {
    key: String,
    title: String,
    max_last_used: u64,
    is_active_profile: bool,
    has_hooks: Option<bool>,
    items: Vec<&'a RecentProject>,
}

/// Projects `recents` into a flat list of collapsible group headers + recent projects.
pub fn build_recent_rows<'a>(
    recents: &[&'a RecentProject],
    store: &ProfileStore,
    active_profile: &str,
    profile_hooks_status: &HashMap<String, bool>,
    group_by: RecentGroupBy,
    collapsed_keys: &HashSet<String>,
) -> Vec<RecentRow<'a>> {
    if group_by == RecentGroupBy::Flat {
        return recents.iter().copied().map(RecentRow::Project).collect();
    }

    let mut buckets: Vec<RecentGroupBucket<'a>> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for &proj in recents {
        let (key, title) = recent_group_key_and_title(proj, store, group_by);
        if let Some(&idx) = index_by_key.get(&key) {
            let b = &mut buckets[idx];
            if proj.last_used > b.max_last_used {
                b.max_last_used = proj.last_used;
            }
            b.items.push(proj);
        } else {
            let idx = buckets.len();
            index_by_key.insert(key.clone(), idx);
            let is_active_profile =
                group_by == RecentGroupBy::Profile && proj.profile == active_profile;
            let has_hooks = if group_by == RecentGroupBy::Profile {
                Some(
                    profile_hooks_status
                        .get(&proj.profile)
                        .copied()
                        .unwrap_or(false),
                )
            } else {
                None
            };
            buckets.push(RecentGroupBucket {
                key,
                title,
                max_last_used: proj.last_used,
                is_active_profile,
                has_hooks,
                items: vec![proj],
            });
        }
    }

    // Order groups: active profile first (in Profile mode), then most recently used, then title.
    buckets.sort_by(|a, b| {
        b.is_active_profile
            .cmp(&a.is_active_profile)
            .then_with(|| b.max_last_used.cmp(&a.max_last_used))
            .then_with(|| {
                a.title
                    .to_ascii_lowercase()
                    .cmp(&b.title.to_ascii_lowercase())
            })
    });

    let mut rows = Vec::with_capacity(recents.len() + buckets.len());
    for bucket in buckets {
        let collapsed = collapsed_keys.contains(&bucket.key);
        let count = bucket.items.len();
        rows.push(RecentRow::GroupHeader {
            key: bucket.key,
            title: bucket.title,
            count,
            is_active_profile: bucket.is_active_profile,
            has_hooks: bucket.has_hooks,
            collapsed,
        });
        if !collapsed {
            for proj in bucket.items {
                rows.push(RecentRow::Project(proj));
            }
        }
    }

    rows
}

pub fn all_recent_group_keys(
    recents: &[&RecentProject],
    store: &ProfileStore,
    group_by: RecentGroupBy,
) -> Vec<String> {
    if group_by == RecentGroupBy::Flat {
        return Vec::new();
    }
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for &proj in recents {
        let (key, _) = recent_group_key_and_title(proj, store, group_by);
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

pub fn recent_group_key_and_title(
    proj: &RecentProject,
    store: &ProfileStore,
    group_by: RecentGroupBy,
) -> (String, String) {
    match group_by {
        RecentGroupBy::Profile => (proj.profile.clone(), proj.profile.clone()),
        RecentGroupBy::ParentDir => {
            let label = proj
                .path
                .parent()
                .map(|p| store.format_display_path(p))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/".to_string());
            (label.clone(), label)
        }
        RecentGroupBy::Flat => (String::new(), String::new()),
    }
}

/// Finds the index of the enclosing `RecentRow::GroupHeader` for a row at `idx` (or `None` if Flat/header).
pub fn parent_recent_header_index(rows: &[RecentRow<'_>], idx: usize) -> Option<usize> {
    if !matches!(rows.get(idx), Some(RecentRow::Project(_))) {
        return None;
    }
    (0..idx)
        .rev()
        .find(|&i| matches!(rows[i], RecentRow::GroupHeader { .. }))
}

pub fn format_tokens_compact(total: u64) -> String {
    if total >= 1_000_000 {
        format!("{:.1}M", total as f64 / 1_000_000.0)
    } else if total >= 1_000 {
        format!("{:.1}k", total as f64 / 1_000.0)
    } else {
        total.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::RunningContainer;
    use crate::sessions::{StateSource, TokenUsage};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn make_session(
        tool: SessionTool,
        id: &str,
        profile: &str,
        host_ws: Option<PathBuf>,
        cwd: &str,
        live_perm: bool,
        live_normal: bool,
    ) -> AiSession {
        let live_container = if live_perm || live_normal {
            Some(RunningContainer {
                id: format!("cid-{id}"),
                name: format!("ctr-{id}"),
                image: "my-claude-image".to_string(),
                status: "Up 1m".to_string(),
                tool: Some("claude".to_string()),
                profile: Some(profile.to_string()),
                workspace: host_ws.as_ref().map(|p| p.to_string_lossy().into_owned()),
                workspace_name: Some("repo".to_string()),
                session_id: Some(id.to_string()),
                ssh_enabled: None,
                extra_mounts: Vec::new(),
            })
        } else {
            None
        };
        let state = if live_perm {
            SessionState::WaitingPermission {
                tool: Some("Bash".to_string()),
                message: None,
            }
        } else if live_normal {
            SessionState::WaitingForInput
        } else {
            SessionState::Idle
        };
        AiSession {
            tool,
            session_id: id.to_string(),
            custom_title: None,
            slug: None,
            profile: profile.to_string(),
            project_dir_encoded: String::new(),
            container_cwd: Some(cwd.to_string()),
            workspace_name: cwd.rsplit('/').next().unwrap_or("ws").to_string(),
            host_workspace_exists: host_ws.is_some(),
            host_workspace: host_ws,
            git_branch: None,
            summary: None,
            first_prompt: Some(format!("Prompt {id}")),
            last_prompt: None,
            message_count: 1,
            tokens: TokenUsage {
                input_tokens: 1500,
                output_tokens: 500,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
            },
            started_at: None,
            updated_at: None,
            state,
            state_source: StateSource::Transcript,
            live_container,
            recent_turns: Vec::new(),
            transcript_path: None,
        }
    }

    #[test]
    fn workspace_grouping_merges_legacy_and_modern_mounts_and_handles_collapse() {
        let tmp = TempDir::new().unwrap();
        let home = crate::config::resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let repo = home.join("IdeaProjects").join("demo");

        // Pre-sorted: PERM live session first, then historical session in same workspace, then missing-dir session
        let s1 = make_session(
            SessionTool::Claude,
            "s1",
            "work",
            Some(repo.clone()),
            "/workspace/IdeaProjects-demo",
            true,
            false,
        );
        let s2 = make_session(
            SessionTool::Codex,
            "s2",
            "default",
            Some(repo),
            "/workspace/demo", // legacy basename mount resolving to same host dir
            false,
            false,
        );
        let s3 = make_session(
            SessionTool::OpenCode,
            "s3",
            "default",
            None,
            "/workspace/temp2",
            false,
            false,
        );

        let refs = vec![&s1, &s2, &s3];
        let collapsed = HashSet::new();
        let rows = build_session_rows(&refs, &store, SessionGroupBy::Workspace, &collapsed);

        // Expect: Header(~/IdeaProjects/demo), s1, s2, Header(/workspace/temp2), s3
        assert_eq!(rows.len(), 5);
        match &rows[0] {
            SessionRow::GroupHeader {
                key,
                count,
                live_count,
                perm_count,
                missing_host,
                collapsed,
                total_tokens,
                ..
            } => {
                assert_eq!(key, "~/IdeaProjects/demo");
                assert_eq!(*count, 2);
                assert_eq!(*live_count, 1);
                assert_eq!(*perm_count, 1);
                assert!(!missing_host);
                assert!(!collapsed);
                assert_eq!(*total_tokens, 4000);
            }
            _ => panic!("expected GroupHeader at index 0"),
        }
        assert_eq!(parent_session_header_index(&rows, 2), Some(0));
        match &rows[3] {
            SessionRow::GroupHeader {
                key, missing_host, ..
            } => {
                assert_eq!(key, "/workspace/temp2");
                assert!(*missing_host);
            }
            _ => panic!("expected missing-host GroupHeader at index 3"),
        }

        // Collapse ~/IdeaProjects/demo -> children s1 and s2 hidden, header keeps counts
        let mut collapsed_set = HashSet::new();
        collapsed_set.insert("~/IdeaProjects/demo".to_string());
        let rows_collapsed =
            build_session_rows(&refs, &store, SessionGroupBy::Workspace, &collapsed_set);
        assert_eq!(rows_collapsed.len(), 3);
        assert!(matches!(
            rows_collapsed[0],
            SessionRow::GroupHeader {
                count: 2,
                perm_count: 1,
                collapsed: true,
                ..
            }
        ));
    }

    #[test]
    fn recent_grouping_pins_active_profile_and_groups_by_parent_dir() {
        let tmp = TempDir::new().unwrap();
        let home = crate::config::resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());

        let recents = [
            RecentProject {
                path: home.join("IdeaProjects").join("app-a"),
                profile: "work".to_string(),
                last_used: 300,
                last_tool: Some("claude".to_string()),
                ssh_agent_enabled: false,
                extra_mounts: Vec::new(),
            },
            RecentProject {
                path: home.join("IdeaProjects").join("app-b"),
                profile: "default".to_string(),
                last_used: 100,
                last_tool: None,
                ssh_agent_enabled: true,
                extra_mounts: Vec::new(),
            },
            RecentProject {
                path: home.join("Lab").join("exp-1"),
                profile: "work".to_string(),
                last_used: 200,
                last_tool: None,
                ssh_agent_enabled: false,
                extra_mounts: Vec::new(),
            },
        ];

        let mut hooks = HashMap::new();
        hooks.insert("default".to_string(), true);
        hooks.insert("work".to_string(), false);

        // Profile mode with active_profile = "default": default group pinned first despite lower last_used
        let rec_refs: Vec<&RecentProject> = recents.iter().collect();
        let rows_prof = build_recent_rows(
            &rec_refs,
            &store,
            "default",
            &hooks,
            RecentGroupBy::Profile,
            &HashSet::new(),
        );
        assert_eq!(rows_prof.len(), 5);
        match &rows_prof[0] {
            RecentRow::GroupHeader {
                key,
                count,
                is_active_profile,
                has_hooks,
                ..
            } => {
                assert_eq!(key, "default");
                assert_eq!(*count, 1);
                assert!(*is_active_profile);
                assert_eq!(*has_hooks, Some(true));
            }
            _ => panic!("expected active profile group header first"),
        }

        // ParentDir mode: ~/IdeaProjects (max_last_used=300, 2 items) before ~/Lab (200, 1 item)
        let rows_parent = build_recent_rows(
            &rec_refs,
            &store,
            "default",
            &hooks,
            RecentGroupBy::ParentDir,
            &HashSet::new(),
        );
        assert_eq!(rows_parent.len(), 5);
        assert!(matches!(
            &rows_parent[0],
            RecentRow::GroupHeader { key, count: 2, .. } if key == "~/IdeaProjects"
        ));
        assert_eq!(parent_recent_header_index(&rows_parent, 2), Some(0));
        assert!(matches!(
            &rows_parent[3],
            RecentRow::GroupHeader { key, count: 1, .. } if key == "~/Lab"
        ));
    }
}
