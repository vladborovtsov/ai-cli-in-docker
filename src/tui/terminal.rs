use crate::docker::build_attach_pty_args;
use anyhow::{Context, Result};
use base64::Engine;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

pub const DEFAULT_PTY_ROWS: u16 = 30;
pub const DEFAULT_PTY_COLS: u16 = 100;
pub const DEFAULT_PTY_SCROLLBACK_LEN: usize = 10_000;
pub const MAX_OSC52_BASE64_BYTES: usize = 8 * 1024 * 1024;
const LOCAL_WHEEL_SCROLL_LINES: isize = 3;
const PTY_WRITE_CHUNK_BYTES: usize = 4096;

/// Viewport-relative `(row, col)` coordinate (`0`-based) for native `vt100` drag selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelectionPoint {
    pub row: u16,
    pub col: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSelection {
    pub anchor: SelectionPoint,
    pub focus: SelectionPoint,
    pub dragging: bool,
}

impl TerminalSelection {
    pub fn normalized_range(&self) -> (SelectionPoint, SelectionPoint) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }
}

pub fn selection_contains(start: SelectionPoint, end: SelectionPoint, row: u16, col: u16) -> bool {
    let pt = SelectionPoint { row, col };
    pt >= start && pt <= end
}

/// An interactive embedded PTY session attached to a running Docker container (`docker exec -it ... tmux attach`).
/// Dropping `EmbeddedTerminal` closes only the host-side `docker exec` client, leaving the detached
/// container running safely so you can re-attach anytime.
pub struct EmbeddedTerminal {
    pub id: usize,
    pub container_id: String,
    pub label: String,
    pub workspace_display: String,
    pub profile: String,
    pub tmux_session: Option<String>,
    pub parser: Arc<Mutex<vt100::Parser>>,
    pub exited: Arc<AtomicBool>,
    pub dirty: Arc<AtomicBool>,
    pub exit_code: Option<u32>,
    master: Box<dyn MasterPty + Send>,
    input_tx: Option<Sender<Vec<u8>>>,
    clipboard_tx: Sender<String>,
    clipboard_rx: Receiver<String>,
    active_mouse_button: Option<MouseButton>,
    selection: Option<TerminalSelection>,
    child: Option<Box<dyn Child + Send + Sync>>,
    _reader_handle: Option<JoinHandle<()>>,
    _writer_handle: Option<JoinHandle<()>>,
    last_size: (u16, u16),
}

impl EmbeddedTerminal {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_docker_attach(
        id: usize,
        container_id: String,
        label: String,
        workspace_display: String,
        profile: String,
        tmux_session: Option<String>,
        rows: u16,
        cols: u16,
    ) -> Result<Self> {
        let args = build_attach_pty_args(&container_id, tmux_session.as_deref(), rows, cols);
        let mut cmd = CommandBuilder::new("docker");
        for arg in args {
            cmd.arg(arg);
        }
        Self::spawn_command(
            id,
            container_id,
            label,
            workspace_display,
            profile,
            tmux_session,
            cmd,
            rows,
            cols,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_command(
        id: usize,
        container_id: String,
        label: String,
        workspace_display: String,
        profile: String,
        tmux_session: Option<String>,
        cmd: CommandBuilder,
        rows: u16,
        cols: u16,
    ) -> Result<Self> {
        let rows = rows.max(4);
        let cols = cols.max(20);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("Failed to allocate PTY for embedded terminal")?;

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("Failed to spawn PTY process for {container_id}"))?;
        // Drop slave in parent so EOF is observed cleanly when the child process exits.
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .context("Failed to clone PTY reader")?;
        let mut writer = pair
            .master
            .take_writer()
            .context("Failed to open PTY writer")?;

        let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>();
        let writer_handle = thread::Builder::new()
            .name(format!("ai-docker-pty-in-{id}"))
            .spawn(move || {
                while let Ok(bytes) = input_rx.recv() {
                    for chunk in bytes.chunks(PTY_WRITE_CHUNK_BYTES) {
                        if writer.write_all(chunk).is_err() {
                            return;
                        }
                    }
                    if writer.flush().is_err() {
                        return;
                    }
                }
            })
            .ok();

        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            rows,
            cols,
            DEFAULT_PTY_SCROLLBACK_LEN,
        )));
        let parser_bg = Arc::clone(&parser);
        let exited = Arc::new(AtomicBool::new(false));
        let exited_bg = Arc::clone(&exited);
        let dirty = Arc::new(AtomicBool::new(true));
        let dirty_bg = Arc::clone(&dirty);
        let (clipboard_tx, clipboard_rx) = mpsc::channel::<String>();
        let clipboard_tx_bg = clipboard_tx.clone();

        let reader_handle = thread::Builder::new()
            .name(format!("ai-docker-pty-{id}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                let mut osc52 = Osc52Extractor::default();
                let mut filtered = Vec::with_capacity(4096);
                let mut acs = AcsTranslator::default();
                let mut translated = Vec::with_capacity(4096);
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            osc52.process(&buf[..n], &mut filtered, |copied| {
                                let _ = clipboard_tx_bg.send(copied);
                            });
                            acs.translate(&filtered, &mut translated);
                            if let Ok(mut p) = parser_bg.lock() {
                                p.process(&translated);
                            }
                            dirty_bg.store(true, Ordering::Release);
                        }
                        Err(_) => break,
                    }
                }
                exited_bg.store(true, Ordering::Relaxed);
                dirty_bg.store(true, Ordering::Release);
            })
            .ok();

        Ok(Self {
            id,
            container_id,
            label,
            workspace_display,
            profile,
            tmux_session,
            parser,
            exited,
            dirty,
            exit_code: None,
            master: pair.master,
            input_tx: Some(input_tx),
            clipboard_tx,
            clipboard_rx,
            active_mouse_button: None,
            selection: None,
            child: Some(child),
            _reader_handle: reader_handle,
            _writer_handle: writer_handle,
            last_size: (rows, cols),
        })
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.max(4);
        let cols = cols.max(20);
        if (rows, cols) == self.last_size {
            return;
        }
        self.last_size = (rows, cols);
        self.clear_selection();
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut p) = self.parser.lock() {
            p.set_size(rows, cols);
        }
        self.dirty.store(true, Ordering::Release);
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn drain_clipboard_copies(&self) -> Vec<String> {
        let mut items = Vec::new();
        while let Ok(text) = self.clipboard_rx.try_recv() {
            items.push(text);
        }
        items
    }

    pub fn active_selection(&self) -> Option<(SelectionPoint, SelectionPoint)> {
        let sel = self.selection?;
        (sel.anchor != sel.focus).then(|| sel.normalized_range())
    }

    pub fn clear_selection(&mut self) {
        if self.selection.take().is_some() {
            self.dirty.store(true, Ordering::Release);
        }
    }

    pub fn application_cursor(&self) -> bool {
        self.parser
            .lock()
            .map(|p| p.screen().application_cursor())
            .unwrap_or(false)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser
            .lock()
            .map(|p| p.screen().bracketed_paste())
            .unwrap_or(false)
    }

    pub fn mouse_protocol(&self) -> (vt100::MouseProtocolMode, vt100::MouseProtocolEncoding) {
        self.parser
            .lock()
            .map(|p| {
                let screen = p.screen();
                (
                    screen.mouse_protocol_mode(),
                    screen.mouse_protocol_encoding(),
                )
            })
            .unwrap_or((
                vt100::MouseProtocolMode::None,
                vt100::MouseProtocolEncoding::Default,
            ))
    }

    pub fn scrollback_offset(&self) -> usize {
        self.parser
            .lock()
            .map(|p| p.screen().scrollback())
            .unwrap_or(0)
    }

    pub fn scroll_scrollback(&mut self, delta_lines: isize) {
        self.clear_selection();
        if let Ok(mut p) = self.parser.lock() {
            let current = p.screen().scrollback();
            let next = if delta_lines >= 0 {
                current.saturating_add(delta_lines as usize)
            } else {
                current.saturating_sub(delta_lines.unsigned_abs())
            };
            p.set_scrollback(next);
            if p.screen().scrollback() != current {
                self.dirty.store(true, Ordering::Release);
            }
        }
    }

    pub fn reset_scrollback(&mut self) {
        if let Ok(mut p) = self.parser.lock() {
            if p.screen().scrollback() != 0 {
                p.set_scrollback(0);
                self.dirty.store(true, Ordering::Release);
            }
        }
    }

    fn write_bytes(&self, bytes: Vec<u8>) {
        if bytes.is_empty() || self.is_exited() {
            return;
        }
        if let Some(tx) = &self.input_tx {
            let _ = tx.send(bytes);
        }
    }

    pub fn send_key(&mut self, key: KeyEvent) {
        if self.is_exited() {
            return;
        }
        self.clear_selection();
        self.reset_scrollback();
        let app_cursor = self.application_cursor();
        if let Some(bytes) = key_event_to_bytes(key, app_cursor) {
            self.write_bytes(bytes);
        }
    }

    /// Forwards pasted clipboard text into the embedded PTY.
    /// Wraps payloads in `\x1b[200~...\x1b[201~` when the child program has enabled DECSET `?2004h`.
    pub fn send_paste(&mut self, text: &str) {
        if self.is_exited() || text.is_empty() {
            return;
        }
        self.clear_selection();
        self.reset_scrollback();
        let bracketed = self.bracketed_paste();
        let bytes = paste_text_to_bytes(text, bracketed);
        self.write_bytes(bytes);
    }

    /// Routes a host mouse event into the embedded PTY viewport.
    /// When the child (`tmux` / Claude / `htop`) has mouse tracking active, encodes and forwards
    /// the event with viewport-relative coordinates (clamping drags/releases that drift outside the
    /// viewport so `tmux` copy-mode finishes cleanly); otherwise supports wheel scrollback and
    /// native `vt100` drag-to-select with automatic clipboard copy on mouse release.
    pub fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        viewport_x: u16,
        viewport_y: u16,
        viewport_w: u16,
        viewport_h: u16,
    ) {
        if viewport_w == 0 || viewport_h == 0 {
            return;
        }
        let max_col = viewport_x.saturating_add(viewport_w - 1);
        let max_row = viewport_y.saturating_add(viewport_h - 1);
        let inside = mouse.column >= viewport_x
            && mouse.row >= viewport_y
            && mouse.column <= max_col
            && mouse.row <= max_row;

        let col = mouse.column.clamp(viewport_x, max_col) - viewport_x;
        let row = mouse.row.clamp(viewport_y, max_row) - viewport_y;

        let is_active_drag_or_release = match mouse.kind {
            MouseEventKind::Down(b) => {
                if !inside {
                    self.clear_selection();
                    return;
                }
                self.active_mouse_button = Some(b);
                false
            }
            MouseEventKind::Drag(b) => self.active_mouse_button == Some(b),
            MouseEventKind::Up(b) => {
                let was_active = self.active_mouse_button == Some(b);
                if was_active {
                    self.active_mouse_button = None;
                }
                was_active
            }
            _ => false,
        };

        if !inside && !is_active_drag_or_release {
            return;
        }

        let (mode, encoding) = self.mouse_protocol();

        if mode != vt100::MouseProtocolMode::None {
            self.clear_selection();
            if self.is_exited() {
                return;
            }
            if let Some(bytes) = mouse_event_to_bytes(mouse, col, row, mode, encoding) {
                self.write_bytes(bytes);
            }
            return;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll_scrollback(LOCAL_WHEEL_SCROLL_LINES),
            MouseEventKind::ScrollDown => self.scroll_scrollback(-LOCAL_WHEEL_SCROLL_LINES),
            MouseEventKind::Down(MouseButton::Left) => {
                let pt = SelectionPoint { row, col };
                self.selection = Some(TerminalSelection {
                    anchor: pt,
                    focus: pt,
                    dragging: true,
                });
                self.dirty.store(true, Ordering::Release);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = &mut self.selection {
                    if sel.dragging {
                        let pt = SelectionPoint { row, col };
                        if sel.focus != pt {
                            sel.focus = pt;
                            self.dirty.store(true, Ordering::Release);
                        }
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(mut sel) = self.selection.take() {
                    if sel.dragging {
                        sel.focus = SelectionPoint { row, col };
                        if sel.anchor != sel.focus {
                            let (start, end) = sel.normalized_range();
                            let extracted = self
                                .parser
                                .lock()
                                .ok()
                                .map(|p| extract_screen_selection(p.screen(), start, end))
                                .unwrap_or_default();
                            if !extracted.is_empty() {
                                let _ = self.clipboard_tx.send(extracted);
                            }
                        }
                    }
                    self.dirty.store(true, Ordering::Release);
                }
            }
            _ => {}
        }
    }

    pub fn poll_exit(&mut self) -> bool {
        if self.exit_code.is_some() {
            return true;
        }
        if let Some(child) = &mut self.child {
            if let Ok(Some(status)) = child.try_wait() {
                self.exit_code = Some(status.exit_code());
                self.exited.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub fn is_exited(&self) -> bool {
        self.exit_code.is_some() || self.exited.load(Ordering::Relaxed)
    }
}

impl Drop for EmbeddedTerminal {
    fn drop(&mut self) {
        self.input_tx.take();
        // Kill only the host-side `docker exec` attach client; the detached container keeps running.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Encodes clipboard paste text for PTY delivery, wrapping in CSI 200~/201~ when
/// bracketed paste mode (`DECSET ?2004h`) is active on the child virtual screen.
pub fn paste_text_to_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\n");
    if !bracketed {
        return normalized.into_bytes();
    }
    let sanitized = normalized.replace("\x1b[200~", "").replace("\x1b[201~", "");
    let mut out = Vec::with_capacity(sanitized.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(sanitized.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

fn mouse_button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

/// Encodes a viewport-relative `MouseEvent` (`0`-based `col`, `row`) into XTerm/SGR mouse bytes
/// matching the active `vt100::MouseProtocolMode` and `MouseProtocolEncoding`.
pub fn mouse_event_to_bytes(
    mouse: MouseEvent,
    col: u16,
    row: u16,
    mode: vt100::MouseProtocolMode,
    encoding: vt100::MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    use vt100::{MouseProtocolEncoding, MouseProtocolMode};

    if mode == MouseProtocolMode::None {
        return None;
    }

    let mut mod_bits: u8 = 0;
    if mouse.modifiers.contains(KeyModifiers::SHIFT) {
        mod_bits |= 4;
    }
    if mouse.modifiers.contains(KeyModifiers::ALT) {
        mod_bits |= 8;
    }
    if mouse.modifiers.contains(KeyModifiers::CONTROL) {
        mod_bits |= 16;
    }

    let (cb, is_release): (u8, bool) = match mouse.kind {
        MouseEventKind::Down(b) => (mouse_button_code(b) | mod_bits, false),
        MouseEventKind::Up(b) => {
            if mode == MouseProtocolMode::Press {
                return None;
            }
            let code = if encoding == MouseProtocolEncoding::Sgr {
                mouse_button_code(b)
            } else {
                3
            };
            (code | mod_bits, true)
        }
        MouseEventKind::Drag(b) => {
            if !matches!(
                mode,
                MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion
            ) {
                return None;
            }
            (mouse_button_code(b) | 32 | mod_bits, false)
        }
        MouseEventKind::Moved => {
            if mode != MouseProtocolMode::AnyMotion {
                return None;
            }
            (35 | mod_bits, false)
        }
        MouseEventKind::ScrollUp => (64 | mod_bits, false),
        MouseEventKind::ScrollDown => (65 | mod_bits, false),
        MouseEventKind::ScrollLeft => (66 | mod_bits, false),
        MouseEventKind::ScrollRight => (67 | mod_bits, false),
    };

    let x = col.saturating_add(1);
    let y = row.saturating_add(1);

    match encoding {
        MouseProtocolEncoding::Sgr => {
            let suffix = if is_release { 'm' } else { 'M' };
            Some(format!("\x1b[<{cb};{x};{y}{suffix}").into_bytes())
        }
        MouseProtocolEncoding::Default => {
            if x > 223 || y > 223 {
                return None;
            }
            Some(vec![0x1b, b'[', b'M', cb + 32, x as u8 + 32, y as u8 + 32])
        }
        MouseProtocolEncoding::Utf8 => {
            let mut out = vec![0x1b, b'[', b'M'];
            let mut buf = [0u8; 4];
            for val in [cb as u32 + 32, x as u32 + 32, y as u32 + 32] {
                let ch = char::from_u32(val)?;
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
    }
}

/// Converts a Crossterm `KeyEvent` into VT100/xterm bytes for the PTY child.
pub fn key_event_to_bytes(key: KeyEvent, application_cursor: bool) -> Option<Vec<u8>> {
    let mods = key.modifiers;
    let alt = mods.contains(KeyModifiers::ALT);
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let shift = mods.contains(KeyModifiers::SHIFT);

    let mod_param = {
        let mut m = 1u8;
        if shift {
            m += 1;
        }
        if alt {
            m += 2;
        }
        if ctrl {
            m += 4;
        }
        m
    };

    match key.code {
        KeyCode::Char(c) => {
            let mut out = Vec::with_capacity(5);
            if alt {
                out.push(0x1b);
            }
            if ctrl {
                if let Some(b) = ctrl_char_byte(c) {
                    out.push(b);
                } else {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
        KeyCode::Enter => Some(if alt {
            b"\x1b\r".to_vec()
        } else {
            b"\r".to_vec()
        }),
        KeyCode::Backspace => Some(if alt {
            b"\x1b\x7f".to_vec()
        } else {
            b"\x7f".to_vec()
        }),
        KeyCode::Tab => Some(if shift {
            b"\x1b[Z".to_vec()
        } else if alt {
            b"\x1b\t".to_vec()
        } else {
            b"\t".to_vec()
        }),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Esc => Some(b"\x1b".to_vec()),
        KeyCode::Up | KeyCode::Down | KeyCode::Right | KeyCode::Left => {
            let suffix = match key.code {
                KeyCode::Up => 'A',
                KeyCode::Down => 'B',
                KeyCode::Right => 'C',
                KeyCode::Left => 'D',
                _ => unreachable!(),
            };
            if mod_param == 1 {
                let prefix = if application_cursor { "\x1bO" } else { "\x1b[" };
                Some(format!("{prefix}{suffix}").into_bytes())
            } else {
                Some(format!("\x1b[1;{mod_param}{suffix}").into_bytes())
            }
        }
        KeyCode::Home | KeyCode::End => {
            let suffix = if key.code == KeyCode::Home { 'H' } else { 'F' };
            if mod_param == 1 {
                let prefix = if application_cursor { "\x1bO" } else { "\x1b[" };
                Some(format!("{prefix}{suffix}").into_bytes())
            } else {
                Some(format!("\x1b[1;{mod_param}{suffix}").into_bytes())
            }
        }
        KeyCode::Insert | KeyCode::Delete | KeyCode::PageUp | KeyCode::PageDown => {
            let code = match key.code {
                KeyCode::Insert => 2,
                KeyCode::Delete => 3,
                KeyCode::PageUp => 5,
                KeyCode::PageDown => 6,
                _ => unreachable!(),
            };
            if mod_param == 1 {
                Some(format!("\x1b[{code}~").into_bytes())
            } else {
                Some(format!("\x1b[{code};{mod_param}~").into_bytes())
            }
        }
        KeyCode::F(n) => f_key_bytes(n, mod_param),
        _ => None,
    }
}

fn ctrl_char_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some((c as u8) - b'a' + 1),
        'A'..='Z' => Some((c as u8) - b'A' + 1),
        '@' | ' ' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn f_key_bytes(n: u8, mod_param: u8) -> Option<Vec<u8>> {
    match n {
        1..=4 => {
            let suffix = match n {
                1 => 'P',
                2 => 'Q',
                3 => 'R',
                4 => 'S',
                _ => unreachable!(),
            };
            if mod_param == 1 {
                Some(format!("\x1bO{suffix}").into_bytes())
            } else {
                Some(format!("\x1b[1;{mod_param}{suffix}").into_bytes())
            }
        }
        5..=12 => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => unreachable!(),
            };
            if mod_param == 1 {
                Some(format!("\x1b[{code}~").into_bytes())
            } else {
                Some(format!("\x1b[{code};{mod_param}~").into_bytes())
            }
        }
        _ => None,
    }
}

/// Extracts text from `vt100::Screen` across the inclusive `(start..=end)` viewport cell range.
/// Joins soft-wrapped lines without synthetic newlines, skips wide-character continuation cells,
/// and trims trailing empty/padding cells cleanly.
pub fn extract_screen_selection(
    screen: &vt100::Screen,
    start: SelectionPoint,
    end: SelectionPoint,
) -> String {
    let (rows, cols) = screen.size();
    if rows == 0 || cols == 0 {
        return String::new();
    }
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let sr = start.row.min(rows - 1);
    let er = end.row.min(rows - 1);
    let sc = start.col.min(cols - 1);
    let ec = end.col.min(cols - 1);

    let mut out = String::new();
    for r in sr..=er {
        let mut c_start = if r == sr { sc } else { 0 };
        let c_end = if r == er { ec } else { cols - 1 };
        if c_start > 0
            && screen
                .cell(r, c_start)
                .is_some_and(vt100::Cell::is_wide_continuation)
        {
            c_start -= 1;
        }

        let mut line = String::new();
        let mut last_non_empty_byte_len = 0usize;
        for c in c_start..=c_end {
            let Some(cell) = screen.cell(r, c) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let text = cell.contents();
            if text.is_empty() {
                line.push(' ');
            } else {
                line.push_str(&text);
                last_non_empty_byte_len = line.len();
            }
        }

        let wrapped = r < er && screen.row_wrapped(r);
        if wrapped {
            out.push_str(&line);
        } else if r < er {
            out.push_str(line[..last_non_empty_byte_len].trim_end_matches(' '));
            out.push('\n');
        } else {
            let sliced = &line[..last_non_empty_byte_len];
            if c_end == cols - 1 {
                out.push_str(sliced.trim_end_matches(' '));
            } else {
                out.push_str(sliced);
            }
        }
    }

    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Osc52State {
    #[default]
    Normal,
    Esc,
    OscPrefix,
    PassthroughOsc,
    PassthroughOscEsc,
    Osc52Payload,
    Osc52Esc,
}

/// Streaming filter that intercepts XTerm OSC 52 clipboard-write sequences
/// (`ESC ] 52 ; <selection> ; <base64> (BEL | ST)`) from container PTY output before
/// `vt100::Parser` discards them, while passing all non-52 OSC and normal bytes untouched.
#[derive(Debug, Default)]
pub(crate) struct Osc52Extractor {
    state: Osc52State,
    prefix: [u8; 3],
    prefix_len: usize,
    payload: Vec<u8>,
    overflow: bool,
}

impl Osc52Extractor {
    pub fn process<F>(&mut self, input: &[u8], out: &mut Vec<u8>, mut on_copy: F)
    where
        F: FnMut(String),
    {
        out.clear();
        out.reserve(input.len());

        for &b in input {
            match self.state {
                Osc52State::Normal => {
                    if b == 0x1b {
                        self.state = Osc52State::Esc;
                    } else {
                        out.push(b);
                    }
                }
                Osc52State::Esc => match b {
                    b']' => {
                        self.prefix_len = 0;
                        self.state = Osc52State::OscPrefix;
                    }
                    0x1b => {
                        out.push(0x1b);
                    }
                    _ => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = Osc52State::Normal;
                    }
                },
                Osc52State::OscPrefix => {
                    const TARGET: &[u8; 3] = b"52;";
                    if b == 0x07 || b == 0x18 || b == 0x1a {
                        out.push(0x1b);
                        out.push(b']');
                        out.extend_from_slice(&self.prefix[..self.prefix_len]);
                        out.push(b);
                        self.prefix_len = 0;
                        self.state = Osc52State::Normal;
                    } else if b == 0x1b {
                        out.push(0x1b);
                        out.push(b']');
                        out.extend_from_slice(&self.prefix[..self.prefix_len]);
                        self.prefix_len = 0;
                        self.state = Osc52State::Esc;
                    } else if b == TARGET[self.prefix_len] {
                        self.prefix[self.prefix_len] = b;
                        self.prefix_len += 1;
                        if self.prefix_len == TARGET.len() {
                            self.prefix_len = 0;
                            self.payload.clear();
                            self.overflow = false;
                            self.state = Osc52State::Osc52Payload;
                        }
                    } else {
                        out.push(0x1b);
                        out.push(b']');
                        out.extend_from_slice(&self.prefix[..self.prefix_len]);
                        out.push(b);
                        self.prefix_len = 0;
                        self.state = Osc52State::PassthroughOsc;
                    }
                }
                Osc52State::PassthroughOsc => match b {
                    0x07 | 0x18 | 0x1a => {
                        out.push(b);
                        self.state = Osc52State::Normal;
                    }
                    0x1b => {
                        self.state = Osc52State::PassthroughOscEsc;
                    }
                    _ => out.push(b),
                },
                Osc52State::PassthroughOscEsc => match b {
                    b'\\' => {
                        out.push(0x1b);
                        out.push(b'\\');
                        self.state = Osc52State::Normal;
                    }
                    b']' => {
                        self.prefix_len = 0;
                        self.state = Osc52State::OscPrefix;
                    }
                    0x1b => {
                        out.push(0x1b);
                    }
                    _ => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = Osc52State::Normal;
                    }
                },
                Osc52State::Osc52Payload => match b {
                    0x07 => {
                        self.finish_payload(&mut on_copy);
                        self.state = Osc52State::Normal;
                    }
                    0x1b => {
                        self.state = Osc52State::Osc52Esc;
                    }
                    0x18 | 0x1a => {
                        self.payload.clear();
                        self.overflow = false;
                        self.state = Osc52State::Normal;
                    }
                    _ => {
                        if !self.overflow {
                            if self.payload.len() < MAX_OSC52_BASE64_BYTES + 64 {
                                self.payload.push(b);
                            } else {
                                self.overflow = true;
                                self.payload.clear();
                            }
                        }
                    }
                },
                Osc52State::Osc52Esc => match b {
                    b'\\' => {
                        self.finish_payload(&mut on_copy);
                        self.state = Osc52State::Normal;
                    }
                    b']' => {
                        self.payload.clear();
                        self.overflow = false;
                        self.prefix_len = 0;
                        self.state = Osc52State::OscPrefix;
                    }
                    0x1b => {
                        self.payload.clear();
                        self.overflow = false;
                        self.state = Osc52State::Esc;
                    }
                    _ => {
                        self.payload.clear();
                        self.overflow = false;
                        out.push(0x1b);
                        out.push(b);
                        self.state = Osc52State::Normal;
                    }
                },
            }
        }
    }

    fn finish_payload<F: FnMut(String)>(&mut self, on_copy: &mut F) {
        if !self.overflow {
            if let Some(decoded) = decode_osc52_payload(&self.payload) {
                on_copy(decoded);
            }
        }
        self.payload.clear();
        self.overflow = false;
    }
}

pub fn decode_osc52_payload(raw: &[u8]) -> Option<String> {
    let sep = raw.iter().position(|&b| b == b';')?;
    let target = &raw[..sep];
    let data = &raw[sep + 1..];

    // Accept empty target (tmux emits `OSC 52 ; ; <b64> BEL`) and standard XTerm clipboard targets.
    if !target
        .iter()
        .all(|b| matches!(b, b'c' | b'p' | b'q' | b's' | b'0'..=b'7'))
    {
        return None;
    }

    let cleaned: Vec<u8> = data
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    // Never allow containers to read the host clipboard (`?`) or wipe it with empty payloads.
    if cleaned.is_empty() || cleaned == b"?" || cleaned.len() > MAX_OSC52_BASE64_BYTES {
        return None;
    }

    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&cleaned)
        .or_else(|_| {
            let trimmed = cleaned.iter().rev().skip_while(|&&b| b == b'=').count();
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(&cleaned[..trimmed])
        })
        .ok()?;

    if decoded.is_empty() {
        return None;
    }

    Some(
        String::from_utf8(decoded)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AcsParseState {
    #[default]
    Normal,
    Esc,
    EscG0,
    EscG1,
    EscCharsetOther(u8),
    Csi,
    StringSeq,
    StringEsc,
}

/// Streaming filter that translates VT100 DEC Special Graphics / Alternate Character Set
/// (`ESC ( 0` ... `ESC ( B`, `ESC ) 0` + `SO`/`SI`) bytes into UTF-8 box-drawing characters
/// before feeding `vt100::Parser::process`, because `vt100` v0.15 ignores `ESC ( 0`.
#[derive(Debug, Default)]
struct AcsTranslator {
    state: AcsParseState,
    g0_acs: bool,
    g1_acs: bool,
    use_g1: bool,
}

impl AcsTranslator {
    fn in_acs(&self) -> bool {
        if self.use_g1 {
            self.g1_acs
        } else {
            self.g0_acs
        }
    }

    fn translate(&mut self, input: &[u8], out: &mut Vec<u8>) {
        out.clear();
        out.reserve(input.len());

        for &b in input {
            match self.state {
                AcsParseState::Normal => match b {
                    0x1b => self.state = AcsParseState::Esc,
                    0x0e => self.use_g1 = true,
                    0x0f => self.use_g1 = false,
                    0x60..=0x7e if self.in_acs() => {
                        if let Some(ch) = dec_special_graphics(b) {
                            let mut utf8 = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
                        } else {
                            out.push(b);
                        }
                    }
                    _ => out.push(b),
                },
                AcsParseState::Esc => match b {
                    b'(' => self.state = AcsParseState::EscG0,
                    b')' => self.state = AcsParseState::EscG1,
                    b'*' | b'+' | b'#' | b' ' => self.state = AcsParseState::EscCharsetOther(b),
                    b'[' => {
                        out.push(0x1b);
                        out.push(b'[');
                        self.state = AcsParseState::Csi;
                    }
                    b']' | b'P' | b'_' | b'^' | b'X' => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = AcsParseState::StringSeq;
                    }
                    _ => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = AcsParseState::Normal;
                    }
                },
                AcsParseState::EscG0 => {
                    match b {
                        b'0' => self.g0_acs = true,
                        b'B' | b'U' | b'A' => self.g0_acs = false,
                        _ => {
                            out.push(0x1b);
                            out.push(b'(');
                            out.push(b);
                        }
                    }
                    self.state = AcsParseState::Normal;
                }
                AcsParseState::EscG1 => {
                    match b {
                        b'0' => self.g1_acs = true,
                        b'B' | b'U' | b'A' => self.g1_acs = false,
                        _ => {
                            out.push(0x1b);
                            out.push(b')');
                            out.push(b);
                        }
                    }
                    self.state = AcsParseState::Normal;
                }
                AcsParseState::EscCharsetOther(prefix) => {
                    out.push(0x1b);
                    out.push(prefix);
                    out.push(b);
                    self.state = AcsParseState::Normal;
                }
                AcsParseState::Csi => {
                    if b == 0x1b {
                        self.state = AcsParseState::Esc;
                    } else {
                        out.push(b);
                        if (0x40..=0x7e).contains(&b) || b == 0x18 || b == 0x1a {
                            self.state = AcsParseState::Normal;
                        }
                    }
                }
                AcsParseState::StringSeq => {
                    out.push(b);
                    if b == 0x07 {
                        self.state = AcsParseState::Normal;
                    } else if b == 0x1b {
                        self.state = AcsParseState::StringEsc;
                    }
                }
                AcsParseState::StringEsc => {
                    out.push(b);
                    if b == b'\\' {
                        self.state = AcsParseState::Normal;
                    } else if b != 0x1b {
                        self.state = AcsParseState::StringSeq;
                    }
                }
            }
        }
    }
}

fn dec_special_graphics(b: u8) -> Option<char> {
    match b {
        b'`' => Some('◆'),
        b'a' => Some('▒'),
        b'f' => Some('°'),
        b'g' => Some('±'),
        b'j' => Some('┘'),
        b'k' => Some('┐'),
        b'l' => Some('┌'),
        b'm' => Some('└'),
        b'n' => Some('┼'),
        b'o' => Some('⎺'),
        b'p' => Some('⎻'),
        b'q' => Some('─'),
        b'r' => Some('⎼'),
        b's' => Some('⎽'),
        b't' => Some('├'),
        b'u' => Some('┤'),
        b'v' => Some('┴'),
        b'w' => Some('┬'),
        b'x' => Some('│'),
        b'y' => Some('≤'),
        b'z' => Some('≥'),
        b'{' => Some('π'),
        b'|' => Some('≠'),
        b'}' => Some('£'),
        b'~' => Some('·'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acs_translator_converts_dec_graphics_and_preserves_csi_and_utf8() {
        let mut tr = AcsTranslator::default();
        let mut out = Vec::new();

        // Standard ACS box with CSI color inside ACS mode + UTF-8 after ESC(B
        let input = b"\x1b(0l\x1b[32mqqq\x1b(B\x1b[0m \xe2\x94\x80 ok\n\x1b(0x a x\nmqqqj\x1b(B";
        tr.translate(input, &mut out);
        assert_eq!(
            String::from_utf8(out.clone()).unwrap(),
            "┌\x1b[32m───\x1b[0m ─ ok\n│ ▒ │\n└───┘"
        );

        // Chunked ESC sequences & split UTF-8 bytes across reads
        let mut tr2 = AcsTranslator::default();
        let mut assembled = Vec::new();
        for chunk in [
            b"\x1b".as_slice(),
            b"(0qq".as_slice(),
            b"q\x1b(".as_slice(),
            b"B \xe2\x94".as_slice(),
            b"\x80".as_slice(),
        ] {
            tr2.translate(chunk, &mut out);
            assembled.extend_from_slice(&out);
        }
        assert_eq!(String::from_utf8(assembled).unwrap(), "─── ─");
    }

    #[test]
    fn key_event_to_bytes_encodes_chars_ctrl_alt_arrows_and_fkeys() {
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE), false),
            Some(b"a".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(
                KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
                false
            ),
            Some(vec![0x02])
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT), false),
            Some(b"\x1bf".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), false),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), false),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL), false),
            Some(b"\x1b[1;5C".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE), false),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            key_event_to_bytes(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE), false),
            Some(b"\x1b[15~".to_vec())
        );
    }

    #[test]
    fn mouse_event_to_bytes_encodes_sgr_utf8_default_and_respects_mode() {
        use vt100::{MouseProtocolEncoding, MouseProtocolMode};

        let wheel_up = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 9,
            row: 4,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            mouse_event_to_bytes(
                wheel_up,
                9,
                4,
                MouseProtocolMode::None,
                MouseProtocolEncoding::Sgr
            ),
            None
        );
        assert_eq!(
            mouse_event_to_bytes(
                wheel_up,
                9,
                4,
                MouseProtocolMode::ButtonMotion,
                MouseProtocolEncoding::Sgr
            ),
            Some(b"\x1b[<64;10;5M".to_vec())
        );

        let release = MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            mouse_event_to_bytes(
                release,
                0,
                0,
                MouseProtocolMode::Press,
                MouseProtocolEncoding::Sgr
            ),
            None
        );
        assert_eq!(
            mouse_event_to_bytes(
                release,
                0,
                0,
                MouseProtocolMode::PressRelease,
                MouseProtocolEncoding::Sgr
            ),
            Some(b"\x1b[<0;1;1m".to_vec())
        );
        assert_eq!(
            mouse_event_to_bytes(
                release,
                0,
                0,
                MouseProtocolMode::PressRelease,
                MouseProtocolEncoding::Default
            ),
            Some(vec![0x1b, b'[', b'M', 35, 33, 33])
        );
        assert!(mouse_event_to_bytes(
            wheel_up,
            100,
            50,
            MouseProtocolMode::PressRelease,
            MouseProtocolEncoding::Utf8
        )
        .is_some());
    }

    #[test]
    fn vt100_scrollback_scrolls_clamps_and_resets_on_input() {
        let mut cmd = portable_pty::CommandBuilder::new("cat");
        cmd.arg("-");
        let mut term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-sb".into(),
            "claude:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd,
            10,
            40,
        )
        .unwrap();

        {
            let mut p = term.parser.lock().unwrap();
            let mut payload = String::new();
            for i in 1..=120 {
                payload.push_str(&format!("line {i}\r\n"));
            }
            p.process(payload.as_bytes());
        }

        assert_eq!(term.scrollback_offset(), 0);
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            1,
            40,
            10,
        );
        assert_eq!(term.scrollback_offset(), LOCAL_WHEEL_SCROLL_LINES as usize);

        // Scroll past available history -> clamps cleanly without panicking
        term.scroll_scrollback(10_000);
        assert!(term.scrollback_offset() > 50);
        assert!(term.scrollback_offset() <= 120);

        // Scroll back down toward bottom
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            1,
            40,
            10,
        );
        let after_down = term.scrollback_offset();
        assert!(after_down < 120);

        // Events outside viewport (row 0 = top bar) are ignored
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 5,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            0,
            1,
            40,
            10,
        );
        assert_eq!(term.scrollback_offset(), after_down);

        // Sending key input automatically resets scrollback to live bottom
        term.send_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(term.scrollback_offset(), 0);
    }

    #[test]
    fn paste_text_to_bytes_wraps_when_bracketed_and_sanitizes() {
        // Bracketed paste wraps with ESC[200~ ... ESC[201~, normalizes CRLF, strips injected markers
        let raw = "line1\r\nline2\x1b[201~injected\x1b[200~tail\nline3";
        let bytes = paste_text_to_bytes(raw, true);
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "\x1b[200~line1\nline2injectedtail\nline3\x1b[201~"
        );

        // Unbracketed paste sends normalized text cleanly without CSI markers
        let unbracketed = paste_text_to_bytes("hello\r\nworld", false);
        assert_eq!(String::from_utf8(unbracketed).unwrap(), "hello\nworld");

        // Verify AcsTranslator preserves DECSET ?2004h / ?2004l for vt100::Parser
        let mut tr = AcsTranslator::default();
        let mut out = Vec::new();
        let mut parser = vt100::Parser::new(24, 80, 0);
        assert!(!parser.screen().bracketed_paste());

        tr.translate(b"\x1b[?2004h", &mut out);
        parser.process(&out);
        assert!(parser.screen().bracketed_paste());

        tr.translate(b"\x1b[?2004l", &mut out);
        parser.process(&out);
        assert!(!parser.screen().bracketed_paste());
    }

    #[test]
    fn embedded_terminal_forwards_large_bracketed_paste_intact() {
        let tmp = tempfile::TempDir::new().unwrap();
        let capture_path = tmp.path().join("pasted.bin");

        let mut cmd = CommandBuilder::new("sh");
        cmd.arg("-c");
        cmd.arg(format!(
            "stty raw -echo 2>/dev/null || true; printf '\\033[?2004hREADY\\r\\n'; exec cat > '{}'",
            capture_path.display()
        ));

        let mut term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-paste".into(),
            "claude:paste".into(),
            "~/paste".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if term.bracketed_paste() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(
            term.bracketed_paste(),
            "expected child ?2004h to be tracked"
        );

        let line = "This is a long multiline block pasted into Claude Code.\n";
        let payload = line.repeat(700); // > 38 KB (exceeds multiple 4KB PTY chunks)
        let expected_len = payload.len() + "\x1b[200~\x1b[201~".len();

        term.send_paste(&payload);

        let write_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut captured = Vec::new();
        while std::time::Instant::now() < write_deadline {
            if let Ok(bytes) = std::fs::read(&capture_path) {
                captured = bytes;
                if captured.len() >= expected_len && captured.ends_with(b"\x1b[201~") {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        assert_eq!(captured.len(), expected_len);
        assert!(captured.starts_with(b"\x1b[200~"));
        assert!(captured.ends_with(b"\x1b[201~"));
        assert_eq!(&captured[6..captured.len() - 6], payload.as_bytes());
    }

    #[test]
    fn embedded_terminal_take_dirty_tracks_pty_output() {
        let mut cmd = CommandBuilder::new("sh");
        cmd.arg("-c");
        cmd.arg("printf 'hello-dirty\\r\\n'; exec cat");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-dirty".into(),
            "claude:dirty".into(),
            "~/dirty".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();

        // Initially dirty on creation
        assert!(term.take_dirty());

        // Wait briefly for PTY reader to consume 'hello-dirty'
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut saw_output_dirty = false;
        while std::time::Instant::now() < deadline {
            if term.take_dirty() {
                let p = term.parser.lock().unwrap();
                if p.screen().contents().contains("hello-dirty") {
                    saw_output_dirty = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(saw_output_dirty, "expected PTY output to set dirty flag");
        // Subsequent idle poll stays clean
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!term.take_dirty());
    }

    #[test]
    fn osc52_extractor_decodes_bel_st_empty_target_and_chunked_streams() {
        let mut ext = Osc52Extractor::default();
        let mut out = Vec::new();
        let mut copies = Vec::new();

        // 1. tmux-style empty target with BEL + standard `c` target with ST + non-52 OSC preserved
        let utf8_b64 =
            base64::engine::general_purpose::STANDARD.encode("🚀 utf8\nline2".as_bytes());
        let stream = format!(
            "pre\x1b]0;Window Title\x07\x1b]52;;aGVsbG8gd29ybGQ=\x07mid\x1b]51;noop\x07\x1b]52;c;{utf8_b64}\x1b\\post"
        );
        ext.process(stream.as_bytes(), &mut out, |s| copies.push(s));
        assert_eq!(
            String::from_utf8(out.clone()).unwrap(),
            "pre\x1b]0;Window Title\x07mid\x1b]51;noop\x07post"
        );
        assert_eq!(copies, vec!["hello world", "🚀 utf8\nline2"]);

        // 2. Unpadded base64 + embedded whitespace + `?` read query & empty payload rejected
        copies.clear();
        let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(b"hi!");
        let security_stream = format!(
            "\x1b]52;c;?\x07\x1b]52;c;\x07\x1b]52;xyz;aGk=\x07\x1b]52;cp; {unpadded}\n\x07"
        );
        ext.process(security_stream.as_bytes(), &mut out, |s| copies.push(s));
        assert!(out.is_empty());
        assert_eq!(copies, vec!["hi!"]);

        // 3. 1-byte chunked streaming preserves non-52 OSC and extracts OSC 52 identically
        let mut ext_chunked = Osc52Extractor::default();
        let mut assembled = Vec::new();
        let mut chunk_copies = Vec::new();
        for &byte in stream.as_bytes() {
            ext_chunked.process(&[byte], &mut out, |s| chunk_copies.push(s));
            assembled.extend_from_slice(&out);
        }
        assert_eq!(
            String::from_utf8(assembled).unwrap(),
            "pre\x1b]0;Window Title\x07mid\x1b]51;noop\x07post"
        );
        assert_eq!(chunk_copies, vec!["hello world", "🚀 utf8\nline2"]);

        // 4. Oversize OSC 52 payload is dropped safely and parser resyncs cleanly
        let mut ext_big = Osc52Extractor::default();
        let mut big_copies = Vec::new();
        ext_big.process(b"\x1b]52;c;", &mut out, |s| big_copies.push(s));
        let filler = vec![b'A'; 1024 * 1024];
        for _ in 0..9 {
            ext_big.process(&filler, &mut out, |s| big_copies.push(s));
        }
        ext_big.process(b"\x07ok\x1b]52;c;YWJj\x07", &mut out, |s| {
            big_copies.push(s)
        });
        assert_eq!(String::from_utf8(out).unwrap(), "ok");
        assert_eq!(big_copies, vec!["abc"]);
    }

    #[test]
    fn embedded_terminal_captures_osc52_from_live_pty_child() {
        let mut cmd = CommandBuilder::new("sh");
        cmd.arg("-c");
        cmd.arg("printf 'before\\033]52;;aGVsbG8gdG11eA==\\007after\\r\\n'; exec cat");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-osc52".into(),
            "claude:osc52".into(),
            "~/osc52".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut copied = Vec::new();
        while std::time::Instant::now() < deadline {
            copied.extend(term.drain_clipboard_copies());
            if !copied.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(copied, vec!["hello tmux"]);

        let screen_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut saw_text = false;
        while std::time::Instant::now() < screen_deadline {
            if term
                .parser
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains("beforeafter")
            {
                saw_text = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(
            saw_text,
            "expected OSC 52 to be stripped leaving beforeafter"
        );
    }

    #[test]
    fn embedded_terminal_clamps_active_drag_and_release_outside_viewport() {
        let tmp = tempfile::TempDir::new().unwrap();
        let capture_path = tmp.path().join("mouse.bin");

        let mut cmd = CommandBuilder::new("sh");
        cmd.arg("-c");
        cmd.arg(format!(
            "stty raw -echo 2>/dev/null || true; printf '\\033[?1002h\\033[?1006hREADY\\r\\n'; exec cat > '{}'",
            capture_path.display()
        ));

        let mut term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-drag".into(),
            "claude:drag".into(),
            "~/drag".into(),
            "default".into(),
            None,
            cmd,
            10,
            40,
        )
        .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if term.mouse_protocol()
                == (
                    vt100::MouseProtocolMode::ButtonMotion,
                    vt100::MouseProtocolEncoding::Sgr,
                )
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(
            term.mouse_protocol(),
            (
                vt100::MouseProtocolMode::ButtonMotion,
                vt100::MouseProtocolEncoding::Sgr
            )
        );

        // Viewport is x=0, y=3, w=40, h=10 (rows 3..=12, cols 0..=39)
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            40,
            10,
        );
        // Drag drifts onto top Tab 4 chrome (row 0) -> clamped to viewport row 0 (1-based y=1)
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: 5,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            40,
            10,
        );
        // Release drifts past bottom-right corner -> clamped to (col=39, row=9) => (x=40, y=10)
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 50,
                row: 20,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            40,
            10,
        );
        // Subsequent stray Up outside viewport with no active drag must be ignored
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 50,
                row: 20,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            40,
            10,
        );

        let expected = "\x1b[<0;6;3M\x1b[<32;6;1M\x1b[<0;40;10m";
        let write_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut captured = String::new();
        while std::time::Instant::now() < write_deadline {
            if let Ok(bytes) = std::fs::read(&capture_path) {
                captured = String::from_utf8_lossy(&bytes).into_owned();
                if captured.len() >= expected.len() {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(captured, expected);
    }

    #[test]
    fn native_vt100_drag_selection_extracts_multiline_wrapped_and_wide_text() {
        let mut cmd = CommandBuilder::new("cat");
        cmd.arg("-");
        let mut term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-sel".into(),
            "claude:sel".into(),
            "~/sel".into(),
            "default".into(),
            None,
            cmd,
            6,
            10,
        )
        .unwrap();

        {
            let mut p = term.parser.lock().unwrap();
            p.set_size(6, 10);
            // Row 0+1: soft-wrapped 15 chars; Row 2: hard line with spaces; Row 3: CJK wide chars
            p.process("abcdefghijklmno\r\nhello   \r\n你好! ok".as_bytes());
        }

        // 1. Forward drag across soft-wrapped rows 0..1 -> joined without fake newline
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: 3,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        assert!(term.active_selection().is_none()); // bare down has anchor == focus
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: 4,
                row: 4,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        assert!(term.active_selection().is_some());
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 4,
                row: 4,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        assert!(term.active_selection().is_none());
        assert_eq!(term.drain_clipboard_copies(), vec!["abcdefghijklmno"]);

        // 2. Reverse drag (bottom-right to top-left) across rows 2..3 (hard newline + wide chars)
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 9,
                row: 6,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 0,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        assert_eq!(term.drain_clipboard_copies(), vec!["hello\n你好! ok"]);

        // 3. Starting on wide-char continuation column (col 1 of '你') includes full character
        {
            let p = term.parser.lock().unwrap();
            let extracted = extract_screen_selection(
                p.screen(),
                SelectionPoint { row: 3, col: 1 },
                SelectionPoint { row: 3, col: 4 },
            );
            assert_eq!(extracted, "你好!");
        }

        // 4. Bare click without drag does not copy anything
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 2,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        assert!(term.drain_clipboard_copies().is_empty());

        // 5. Keypress clears an in-progress selection
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        term.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: 3,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            0,
            3,
            10,
            6,
        );
        assert!(term.active_selection().is_some());
        term.send_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(term.active_selection().is_none());
    }
}
