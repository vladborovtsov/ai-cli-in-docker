use crate::docker::build_attach_pty_args;
use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

pub const DEFAULT_PTY_ROWS: u16 = 30;
pub const DEFAULT_PTY_COLS: u16 = 100;

/// An interactive embedded PTY session attached to a running Docker container (`docker exec -it ... tmux attach`).
/// Dropping `EmbeddedTerminal` closes only the host-side `docker exec` client, leaving the detached
/// container running safely so you can re-attach anytime.
pub struct EmbeddedTerminal {
    pub container_id: String,
    pub label: String,
    pub workspace_display: String,
    pub profile: String,
    pub tmux_session: Option<String>,
    pub parser: Arc<Mutex<vt100::Parser>>,
    pub exited: Arc<AtomicBool>,
    pub exit_code: Option<u32>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Option<Box<dyn Child + Send + Sync>>,
    _reader_handle: Option<JoinHandle<()>>,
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
        let writer = pair
            .master
            .take_writer()
            .context("Failed to open PTY writer")?;

        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 1000)));
        let parser_bg = Arc::clone(&parser);
        let exited = Arc::new(AtomicBool::new(false));
        let exited_bg = Arc::clone(&exited);

        let reader_handle = thread::Builder::new()
            .name(format!("ai-docker-pty-{id}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                let mut acs = AcsTranslator::default();
                let mut translated = Vec::with_capacity(4096);
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            acs.translate(&buf[..n], &mut translated);
                            if let Ok(mut p) = parser_bg.lock() {
                                p.process(&translated);
                            }
                        }
                        Err(_) => break,
                    }
                }
                exited_bg.store(true, Ordering::Relaxed);
            })
            .ok();

        Ok(Self {
            container_id,
            label,
            workspace_display,
            profile,
            tmux_session,
            parser,
            exited,
            exit_code: None,
            master: pair.master,
            writer,
            child: Some(child),
            _reader_handle: reader_handle,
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
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut p) = self.parser.lock() {
            p.set_size(rows, cols);
        }
    }

    pub fn application_cursor(&self) -> bool {
        self.parser
            .lock()
            .map(|p| p.screen().application_cursor())
            .unwrap_or(false)
    }

    pub fn send_key(&mut self, key: KeyEvent) {
        if self.is_exited() {
            return;
        }
        let app_cursor = self.application_cursor();
        if let Some(bytes) = key_event_to_bytes(key, app_cursor) {
            let _ = self.writer.write_all(&bytes);
            let _ = self.writer.flush();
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
        // Kill only the host-side `docker exec` attach client; the detached container keeps running.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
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
        KeyCode::Enter => Some(if alt { b"\x1b\r".to_vec() } else { b"\r".to_vec() }),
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
            key_event_to_bytes(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL), false),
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
}
