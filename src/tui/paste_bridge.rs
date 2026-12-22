use crate::config::resolve_path;
use crate::docker::ContainerExtraMount;
use anyhow::{bail, Context, Result};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CONTAINER_PASTE_DIR: &str = "/tmp/ai-docker-paste";
pub const MAX_PASTE_FILE_BYTES: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteBridgeAction {
    InjectPaths(String),
    ForwardRawCtrlV,
    Info(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteBridgeResult {
    pub terminal_id: usize,
    pub action: PasteBridgeAction,
}

pub struct ActivePasteBridge {
    pub label: String,
    pub receiver: Receiver<PasteBridgeResult>,
}

/// Parses pasted terminal text (Finder/Explorer drag-and-drop or copied paths) into existing regular host files.
/// Returns `None` if empty or if any non-empty item does not resolve to an existing file on disk, ensuring normal text
/// and code snippets are never misinterpreted.
pub fn parse_pasted_host_files(text: &str) -> Option<Vec<PathBuf>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Single unescaped, unquoted path (e.g. Finder "Copy Pathname" or Windows Explorer path)
    if !trimmed.contains('\n') && !trimmed.contains('\r') && !trimmed.starts_with(['\'', '"']) {
        if let Some(p) = resolve_existing_file(trimmed) {
            return Some(vec![p]);
        }
    }

    // 2. Shell-tokenized paths (supports drag-and-drop single/double quotes, backslash escapes, and multi-file drops)
    let tokens = split_shell_like_tokens(trimmed)?;
    if tokens.is_empty() {
        return None;
    }

    let mut files = Vec::with_capacity(tokens.len());
    for tok in tokens {
        let path = resolve_existing_file(&tok)?;
        files.push(path);
    }
    Some(files)
}

fn resolve_existing_file(raw: &str) -> Option<PathBuf> {
    let candidate = expand_tilde_str(raw.trim());
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

fn expand_tilde_str(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        if let Some(home) = env::var_os("AI_DOCKER_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| {
                env::var_os("USERPROFILE")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
        {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

fn split_shell_like_tokens(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in input.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            in_token = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            in_token = true;
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' if cfg!(not(windows)) => escape = true,
                _ => cur.push(ch),
            }
            in_token = true;
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                in_token = true;
            }
            '"' => {
                in_double = true;
                in_token = true;
            }
            '\\' if cfg!(not(windows)) => {
                escape = true;
                in_token = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            _ => {
                cur.push(ch);
                in_token = true;
            }
        }
    }

    if escape || in_single || in_double {
        return None;
    }
    if in_token {
        tokens.push(cur);
    }
    Some(tokens)
}

pub fn format_container_path_arg(path: &str) -> String {
    if path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':' | b'@'))
    {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

pub fn rewrite_workspace_path(
    host_file: &Path,
    host_workspace: Option<&Path>,
    container_workspace_name: Option<&str>,
    extra_mounts: &[ContainerExtraMount],
) -> Option<String> {
    let resolved_file = resolve_path(host_file);
    let mut best: Option<(usize, String)> = None;

    let mut try_root = |host_root: &Path, container_root: &str| {
        let resolved_root = resolve_path(host_root);
        let Ok(rel) = resolved_file.strip_prefix(&resolved_root) else {
            return;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return;
        }
        let depth = resolved_root.components().count();
        let trimmed_root = container_root.trim_end_matches('/');
        let mapped = format!("{trimmed_root}/{rel_str}");
        if best
            .as_ref()
            .is_none_or(|(best_depth, _)| depth > *best_depth)
        {
            best = Some((depth, mapped));
        }
    };

    if let (Some(ws), Some(ws_name)) = (
        host_workspace,
        container_workspace_name.filter(|s| !s.is_empty()),
    ) {
        try_root(ws, &format!("/workspace/{ws_name}"));
    }
    for mount in extra_mounts {
        if !mount.container_path.is_empty() {
            try_root(&mount.host_path, &mount.container_path);
        }
    }

    best.map(|(_, path)| path)
}

pub fn try_rewrite_all_in_workspace(
    files: &[PathBuf],
    host_workspace: Option<&Path>,
    container_workspace_name: Option<&str>,
    extra_mounts: &[ContainerExtraMount],
) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut mapped = Vec::with_capacity(files.len());
    for f in files {
        let container_path =
            rewrite_workspace_path(f, host_workspace, container_workspace_name, extra_mounts)?;
        mapped.push(format_container_path_arg(&container_path));
    }
    Some(mapped.join(" "))
}

pub fn sanitize_staged_filename(path: &Path, stamp_ms: u128, index: usize) -> String {
    let raw_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let mut sanitized: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    sanitized = sanitized.trim_matches('.').to_string();
    if sanitized.is_empty() {
        sanitized = "file".to_string();
    }
    // Keep filenames bounded cleanly while preserving any extension
    if sanitized.len() > 80 {
        sanitized.truncate(80);
    }
    if index == 0 {
        format!("{stamp_ms}_{sanitized}")
    } else {
        format!("{stamp_ms}_{index}_{sanitized}")
    }
}

fn validate_stage_file_size(path: &Path) -> Result<()> {
    let meta = fs::metadata(path)
        .with_context(|| format!("Cannot inspect host file {}", path.display()))?;
    if !meta.is_file() {
        bail!("Not a regular file: {}", path.display());
    }
    if meta.len() > MAX_PASTE_FILE_BYTES {
        let mb = meta.len() as f64 / (1024.0 * 1024.0);
        bail!(
            "File {} is {mb:.1} MB (exceeds {} MB auto-stage limit)",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
            MAX_PASTE_FILE_BYTES / (1024 * 1024)
        );
    }
    Ok(())
}

fn copy_file_to_container(
    container_id: &str,
    host_file: &Path,
    container_path: &str,
) -> Result<()> {
    validate_stage_file_size(host_file)?;

    let mkdir_out = Command::new("docker")
        .args(["exec", container_id, "mkdir", "-p", CONTAINER_PASTE_DIR])
        .output()
        .context("Failed to execute docker exec mkdir")?;
    if !mkdir_out.status.success() {
        let err = String::from_utf8_lossy(&mkdir_out.stderr);
        bail!("docker exec mkdir failed: {}", err.trim());
    }

    let dst = format!("{container_id}:{container_path}");
    let cp_out = Command::new("docker")
        .arg("cp")
        .arg(host_file)
        .arg(&dst)
        .output()
        .context("Failed to execute docker cp")?;
    if !cp_out.status.success() {
        let err = String::from_utf8_lossy(&cp_out.stderr);
        bail!("docker cp failed: {}", err.trim());
    }

    // Best-effort chmod 0644 so both root and libmockuid UID 1000 processes can read staged files cleanly.
    let _ = Command::new("docker")
        .args(["exec", container_id, "chmod", "0644", container_path])
        .output();

    Ok(())
}

fn stage_host_files(
    files: &[PathBuf],
    container_id: &str,
    host_workspace: Option<&Path>,
    container_workspace_name: Option<&str>,
    extra_mounts: &[ContainerExtraMount],
) -> Result<String> {
    let stamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let mut container_args = Vec::with_capacity(files.len());

    for (idx, file) in files.iter().enumerate() {
        if let Some(ws_path) =
            rewrite_workspace_path(file, host_workspace, container_workspace_name, extra_mounts)
        {
            container_args.push(format_container_path_arg(&ws_path));
            continue;
        }

        let resolved = resolve_path(file);
        let staged_name = sanitize_staged_filename(&resolved, stamp_ms, idx);
        let container_path = format!("{CONTAINER_PASTE_DIR}/{staged_name}");
        copy_file_to_container(container_id, &resolved, &container_path)?;
        container_args.push(format_container_path_arg(&container_path));
    }

    Ok(container_args.join(" "))
}

pub fn start_stage_files_job(
    terminal_id: usize,
    container_id: String,
    host_workspace: Option<PathBuf>,
    container_workspace_name: Option<String>,
    extra_mounts: Vec<ContainerExtraMount>,
    files: Vec<PathBuf>,
) -> Receiver<PasteBridgeResult> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name(format!("ai-docker-stage-file-{terminal_id}"))
        .spawn(move || {
            let action = match stage_host_files(
                &files,
                &container_id,
                host_workspace.as_deref(),
                container_workspace_name.as_deref(),
                &extra_mounts,
            ) {
                Ok(joined) => PasteBridgeAction::InjectPaths(joined),
                Err(e) => PasteBridgeAction::Error(format!("{e}")),
            };
            let _ = tx.send(PasteBridgeResult {
                terminal_id,
                action,
            });
        })
        .ok();
    rx
}

pub fn start_clipboard_image_job(
    terminal_id: usize,
    container_id: String,
    explicit_hotkey: bool,
) -> Receiver<PasteBridgeResult> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name(format!("ai-docker-clip-img-{terminal_id}"))
        .spawn(move || {
            let stamp_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let temp_path = env::temp_dir().join(format!(
                "ai-docker-clipboard-{}-{stamp_ms}.png",
                std::process::id()
            ));

            let action = match extract_clipboard_image_png(&temp_path) {
                Ok(true) => {
                    let container_path = format!("{CONTAINER_PASTE_DIR}/clipboard-{stamp_ms}.png");
                    let res = copy_file_to_container(&container_id, &temp_path, &container_path);
                    let _ = fs::remove_file(&temp_path);
                    match res {
                        Ok(()) => PasteBridgeAction::InjectPaths(container_path),
                        Err(e) => PasteBridgeAction::Error(format!("{e}")),
                    }
                }
                Ok(false) => {
                    let _ = fs::remove_file(&temp_path);
                    if explicit_hotkey {
                        PasteBridgeAction::Info("Clipboard does not contain an image.".into())
                    } else {
                        PasteBridgeAction::ForwardRawCtrlV
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(&temp_path);
                    if explicit_hotkey {
                        PasteBridgeAction::Error(format!("Clipboard image read failed: {e}"))
                    } else {
                        PasteBridgeAction::ForwardRawCtrlV
                    }
                }
            };

            let _ = tx.send(PasteBridgeResult {
                terminal_id,
                action,
            });
        })
        .ok();
    rx
}

#[cfg(target_os = "macos")]
fn extract_clipboard_image_png(out_path: &Path) -> Result<bool> {
    // JXA script uses Cocoa AppKit NSPasteboard + NSBitmapImageRep to convert PNG/TIFF/NSImage to PNG cleanly.
    const SCRIPT: &str = r#"
ObjC.import('AppKit');
ObjC.import('Foundation');
var args = $.NSProcessInfo.processInfo.arguments;
var outPath = ObjC.unwrap(args.objectAtIndex(args.count - 1));
var pb = $.NSPasteboard.generalPasteboard;
var pngData = pb.dataForType($.NSPasteboardTypePNG);
if (!pngData || pngData.isNil()) {
    var tiffData = pb.dataForType($.NSPasteboardTypeTIFF);
    if (tiffData && !tiffData.isNil()) {
        var rep = $.NSBitmapImageRep.imageRepWithData(tiffData);
        if (rep && !rep.isNil()) {
            pngData = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $.NSDictionary.dictionary);
        }
    }
}
if (!pngData || pngData.isNil()) {
    var img = $.NSImage.alloc.initWithPasteboard(pb);
    if (img && !img.isNil()) {
        var tiff = img.TIFFRepresentation;
        if (tiff && !tiff.isNil()) {
            var rep = $.NSBitmapImageRep.imageRepWithData(tiff);
            if (rep && !rep.isNil()) {
                pngData = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $.NSDictionary.dictionary);
            }
        }
    }
}
if (pngData && !pngData.isNil()) {
    pngData.writeToFileAtomically(outPath, true);
} else {
    $.exit(2);
}
"#;
    let output = Command::new("osascript")
        .arg("-l")
        .arg("JavaScript")
        .arg("-e")
        .arg(SCRIPT)
        .arg(out_path)
        .output()
        .context("Failed to execute osascript for macOS clipboard image check")?;

    if output.status.success() && out_path.is_file() {
        return Ok(true);
    }
    if output.status.code() == Some(2) {
        return Ok(false);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    bail!("{}", stderr.trim());
}

#[cfg(target_os = "linux")]
fn extract_clipboard_image_png(out_path: &Path) -> Result<bool> {
    if env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Ok(out) = Command::new("wl-paste")
            .args(["--no-newline", "--type", "image/png"])
            .output()
        {
            if out.status.success() && !out.stdout.is_empty() {
                fs::write(out_path, &out.stdout)?;
                return Ok(true);
            }
        }
    }
    if env::var_os("DISPLAY").is_some() {
        if let Ok(out) = Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "image/png", "-o"])
            .output()
        {
            if out.status.success() && !out.stdout.is_empty() {
                fs::write(out_path, &out.stdout)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "windows")]
fn extract_clipboard_image_png(out_path: &Path) -> Result<bool> {
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
         $img = [System.Windows.Forms.Clipboard]::GetImage(); \
         if ($null -eq $img) {{ exit 2 }}; \
         $img.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png)",
        out_path.to_string_lossy().replace('\'', "''")
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", &script])
        .output()
        .context("Failed to execute powershell for Windows clipboard image check")?;
    if output.status.success() && out_path.is_file() {
        return Ok(true);
    }
    if output.status.code() == Some(2) {
        return Ok(false);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    bail!("{}", stderr.trim());
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn extract_clipboard_image_png(_out_path: &Path) -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parse_pasted_host_files_handles_quotes_escapes_multi_and_non_files() {
        let tmp = TempDir::new().unwrap();
        let root = resolve_path(tmp.path());
        let f1 = root.join("Screenshot 2026-12-15.png");
        let f2 = root.join("spec.pdf");
        let dir = root.join("subdir");
        fs::write(&f1, b"png").unwrap();
        fs::write(&f2, b"pdf").unwrap();
        fs::create_dir_all(&dir).unwrap();

        // 1. Single unquoted file path with spaces
        let parsed = parse_pasted_host_files(&f1.to_string_lossy()).unwrap();
        assert_eq!(parsed, vec![f1.clone()]);

        // 2. Single-quoted drag & drop path
        let sq = format!("'{}'", f1.display());
        assert_eq!(parse_pasted_host_files(&sq).unwrap(), vec![f1.clone()]);

        // 3. Backslash-escaped path with spaces (Unix shell drag-and-drop convention)
        #[cfg(not(windows))]
        {
            let esc = f1.to_string_lossy().replace(' ', "\\ ");
            assert_eq!(parse_pasted_host_files(&esc).unwrap(), vec![f1.clone()]);
        }

        // 4. Multi-file drop
        let multi = format!("'{}' \"{}\"", f1.display(), f2.display());
        assert_eq!(
            parse_pasted_host_files(&multi).unwrap(),
            vec![f1.clone(), f2]
        );

        // 5. Directories, nonexistent paths, or multi-line code snippets must NOT match
        assert!(parse_pasted_host_files(&dir.to_string_lossy()).is_none());
        assert!(parse_pasted_host_files("/tmp/definitely_missing_xyz_999.png").is_none());
        assert!(parse_pasted_host_files("hello world\nfoo bar").is_none());
        assert!(parse_pasted_host_files(&format!("check this {}", f1.display())).is_none());
    }

    #[test]
    fn sanitize_filename_and_workspace_rewrite_work() {
        let tmp = TempDir::new().unwrap();
        let root = resolve_path(tmp.path());
        let ws = root.join("my-repo");
        let docs = ws.join("docs");
        fs::create_dir_all(&docs).unwrap();

        let in_ws = docs.join("my screen.png");
        let external = root.join("Desktop Shot (1).png");
        fs::write(&in_ws, b"123").unwrap();
        fs::write(&external, b"456").unwrap();

        // In-workspace path rewrites directly without staging
        let rewritten = try_rewrite_all_in_workspace(
            std::slice::from_ref(&in_ws),
            Some(&ws),
            Some("my-repo"),
            &[],
        )
        .unwrap();
        assert_eq!(rewritten, "'/workspace/my-repo/docs/my screen.png'");

        // Extra mounted directory files also rewrite directly without staging
        let shared = root.join("shared-lib");
        fs::create_dir_all(&shared).unwrap();
        let in_extra = shared.join("spec.md");
        fs::write(&in_extra, b"spec").unwrap();
        let extra = vec![ContainerExtraMount {
            host_path: shared,
            container_path: "/workspace/shared-lib".into(),
            read_only: true,
        }];
        let rewritten_both = try_rewrite_all_in_workspace(
            &[in_ws.clone(), in_extra],
            Some(&ws),
            Some("my-repo"),
            &extra,
        )
        .unwrap();
        assert_eq!(
            rewritten_both,
            "'/workspace/my-repo/docs/my screen.png' /workspace/shared-lib/spec.md"
        );

        // Mixed external + in-workspace is NOT purely in-workspace
        assert!(try_rewrite_all_in_workspace(
            &[in_ws, external.clone()],
            Some(&ws),
            Some("my-repo"),
            &extra,
        )
        .is_none());

        // Sanitized container filename removes spaces & parentheses while preserving extension
        let safe = sanitize_staged_filename(&external, 1700000000000, 0);
        assert_eq!(safe, "1700000000000_Desktop_Shot__1_.png");
        assert!(validate_stage_file_size(&external).is_ok());
    }
}
