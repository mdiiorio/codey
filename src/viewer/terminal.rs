//! The terminal tab: `alacritty_terminal` runs the shell on a pty and keeps
//! the screen; this draws the visible rows with GPUI and turns keystrokes
//! into the bytes a terminal sends.
//!
//! Dragging selects (double-click a word, triple-click a line, Option-drag
//! a block, Shift-click extends) and ⌘C copies.
//!
//! Programs report their status (working, waiting on the user, done) with
//! OSC 7501, which `alacritty_terminal` drops: [`TappedPty`] scans the
//! output for it on the pty thread, before the parser.
//!
//! A program that asks for the mouse (xterm's modes 1000/1002/1003, in the
//! SGR, UTF-8 or X10 encoding) gets clicks, drags, moves and the wheel;
//! Shift keeps them for selecting and scrolling back here.
//!
//! Links a program writes (OSC 8) are underlined while ⌘ is held over them,
//! and ⌘-click hands them to the window to open (`TerminalEvent::OpenLink`).
//!
//! A `path:line` or web address written as plain text is a link too, when
//! the path names a file. ⌘-click is always codey's, never the program's.
//!
//! Not yet: IME.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions as _, Scroll};
use alacritty_terminal::index::{Column, Direction as Side, Line, Point as GridPoint};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Flags, Hyperlink};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode, viewport_to_point};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::link;
use crate::program_status::{self, Record, Records, Signal};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(terminal, [Paste, CopySelection]);

/// What the terminal asks of the window around it.
pub(super) enum TerminalEvent {
    /// A link was ⌘-clicked: its URI, as the program wrote it.
    OpenLink(String),
}

/// The terminal's key context.
const CONTEXT: &str = "Terminal";

/// Lines of scrollback kept.
const SCROLLBACK: usize = 10_000;

pub(super) fn bind_keys(cx: &mut App) {
    // Keys the window binds without a context belong to the shell here:
    // `NoAction` switches the binding off, so the key reaches `key_down`.
    // Only ⌘ shortcuts and Ctrl+` stay with the window.
    let to_shell = ["tab", "shift-tab", "f7", "shift-f7", "alt-f7", "shift-alt-f7", "ctrl-tab", "shift-f10", "ctrl-shift-i"];
    cx.bind_keys(to_shell.map(|key| KeyBinding::new(key, NoAction, Some(CONTEXT))));
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-v", Paste, Some(CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-v", Paste, Some(CONTEXT)),
        // In place of the window's own ⌘C, which has nothing to copy here.
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", CopySelection, Some(CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-c", CopySelection, Some(CONTEXT)),
    ]);
}

/// What the pty thread tells the view.
enum ShellEvent {
    Term(Event),
    /// An OSC 7501 query or report, or a mark that clears reports.
    Status(Signal),
}

/// Hands the pty thread's events to the view.
#[derive(Clone)]
struct Listener(UnboundedSender<ShellEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.unbounded_send(ShellEvent::Term(event));
    }
}

/// The shell's pty, with its output scanned for OSC 7501 as the pty thread
/// reads it. The scan reads a second handle on the pty, which shares the
/// first's buffer and non-blocking flag, so the event loop polls the pty as
/// before and parses exactly the bytes the scanner saw.
#[cfg(unix)]
struct TappedPty {
    pty: AnyPty,
    reader: Tap,
}

/// A shell's pty: one this process started, or one handed over by the
/// binary it replaced (see `restart.rs`).
#[cfg(unix)]
enum AnyPty {
    Started(tty::Pty),
    Adopted(Adopted),
}

/// A pty and shell handed over across a restart. It does what `tty::Pty`
/// does without the `Child` handle that only the process that spawned the
/// shell had: it watches SIGCHLD and asks for the shell's id with `waitpid`.
#[cfg(unix)]
struct Adopted {
    file: std::fs::File,
    pid: i32,
    signals: std::os::unix::net::UnixStream,
    sig_id: signal_hook::SigId,
    /// The program hasn't been told to redraw yet.
    redraw: bool,
}

#[cfg(unix)]
impl Adopted {
    fn new(fd: std::os::fd::RawFd, pid: i32) -> std::io::Result<Self> {
        use std::os::fd::FromRawFd as _;
        if !crate::restart::is_open(fd) {
            return Err(std::io::Error::other(format!("descriptor {fd} isn't open")));
        }
        // SAFETY: the descriptor was handed over open, for this pty only, and nothing else owns it.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        // SAFETY: plain `fcntl` calls on a descriptor this owns.
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
        }
        let (sender, signals) = std::os::unix::net::UnixStream::pair()?;
        // The shell may have exited while the binaries changed, before
        // SIGCHLD was watched: a byte waiting makes the loop look once.
        use std::io::Write as _;
        (&sender).write_all(&[0])?;
        let sig_id = signal_hook::low_level::pipe::register(signal_hook::consts::SIGCHLD, sender)?;
        signals.set_nonblocking(true)?;
        Ok(Self { file, pid, signals, sig_id, redraw: true })
    }
}

#[cfg(unix)]
impl Drop for Adopted {
    fn drop(&mut self) {
        // As `tty::Pty` does: hang up the shell and reap it.
        // SAFETY: signalling and waiting on this process's own child.
        unsafe {
            libc::kill(self.pid, libc::SIGHUP);
        }
        signal_hook::low_level::unregister(self.sig_id);
        let mut status = 0;
        // SAFETY: as above.
        unsafe { libc::waitpid(self.pid, &mut status, 0) };
    }
}

/// `alacritty_terminal`'s keys for the pty and its child signal (`tty/unix.rs`).
#[cfg(unix)]
const PTY_READ_WRITE_TOKEN: usize = 0;
#[cfg(unix)]
const PTY_CHILD_EVENT_TOKEN: usize = 1;

#[cfg(unix)]
impl AnyPty {
    fn file(&self) -> &std::fs::File {
        match self {
            AnyPty::Started(pty) => pty.file(),
            AnyPty::Adopted(a) => &a.file,
        }
    }

    fn pid(&self) -> i32 {
        match self {
            AnyPty::Started(pty) => pty.child().id() as i32,
            AnyPty::Adopted(a) => a.pid,
        }
    }
}

#[cfg(unix)]
struct Tap {
    file: std::fs::File,
    scanner: program_status::Scanner,
    listener: Listener,
}

#[cfg(unix)]
impl TappedPty {
    fn new(pty: AnyPty, listener: Listener) -> std::io::Result<Self> {
        let file = pty.file().try_clone()?;
        let mut scanner = program_status::Scanner::default();
        scanner.raw = std::env::var_os(STATUS_LOG).is_some();
        Ok(Self { pty, reader: Tap { file, scanner, listener } })
    }
}

#[cfg(unix)]
impl std::io::Read for Tap {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        let tx = &self.listener.0;
        self.scanner.feed(&buf[..n], |signal| {
            let _ = tx.unbounded_send(ShellEvent::Status(signal));
        });
        Ok(n)
    }
}

#[cfg(unix)]
impl tty::EventedReadWrite for TappedPty {
    type Reader = Tap;
    type Writer = std::fs::File;

    unsafe fn register(
        &mut self,
        poll: &Arc<polling::Poller>,
        mut interest: polling::Event,
        mode: polling::PollMode,
    ) -> std::io::Result<()> {
        match &mut self.pty {
            // SAFETY: the pty is owned by `self`, so it outlives its registration as the caller requires.
            AnyPty::Started(pty) => unsafe { pty.register(poll, interest, mode) },
            AnyPty::Adopted(a) => {
                interest.key = PTY_READ_WRITE_TOKEN;
                // SAFETY: as above, for the file and the signal pipe.
                unsafe {
                    poll.add_with_mode(&a.file, interest, mode)?;
                    poll.add_with_mode(&a.signals, polling::Event::readable(PTY_CHILD_EVENT_TOKEN), polling::PollMode::Level)
                }
            }
        }
    }

    fn reregister(&mut self, poll: &Arc<polling::Poller>, mut interest: polling::Event, mode: polling::PollMode) -> std::io::Result<()> {
        match &mut self.pty {
            AnyPty::Started(pty) => pty.reregister(poll, interest, mode),
            AnyPty::Adopted(a) => {
                interest.key = PTY_READ_WRITE_TOKEN;
                poll.modify_with_mode(&a.file, interest, mode)?;
                poll.modify_with_mode(&a.signals, polling::Event::readable(PTY_CHILD_EVENT_TOKEN), polling::PollMode::Level)
            }
        }
    }

    fn deregister(&mut self, poll: &Arc<polling::Poller>) -> std::io::Result<()> {
        match &mut self.pty {
            AnyPty::Started(pty) => pty.deregister(poll),
            AnyPty::Adopted(a) => {
                poll.delete(&a.file)?;
                poll.delete(&a.signals)
            }
        }
    }

    fn reader(&mut self) -> &mut Tap {
        &mut self.reader
    }

    fn writer(&mut self) -> &mut std::fs::File {
        match &mut self.pty {
            AnyPty::Started(pty) => pty.writer(),
            AnyPty::Adopted(a) => &mut a.file,
        }
    }
}

#[cfg(unix)]
impl tty::EventedPty for TappedPty {
    fn next_child_event(&mut self) -> Option<tty::ChildEvent> {
        match &mut self.pty {
            AnyPty::Started(pty) => pty.next_child_event(),
            AnyPty::Adopted(a) => {
                use std::io::Read as _;
                let mut buf = [0u8; 1];
                (&a.signals).read(&mut buf).ok()?;
                let mut status = 0;
                // SAFETY: asking about this process's own child, without waiting.
                let done = unsafe { libc::waitpid(a.pid, &mut status, libc::WNOHANG) };
                use std::os::unix::process::ExitStatusExt as _;
                (done == a.pid).then(|| tty::ChildEvent::Exited(Some(std::process::ExitStatus::from_raw(status))))
            }
        }
    }
}

#[cfg(unix)]
impl alacritty_terminal::event::OnResize for TappedPty {
    fn on_resize(&mut self, size: WindowSize) {
        match &mut self.pty {
            AnyPty::Started(pty) => pty.on_resize(size),
            AnyPty::Adopted(a) => {
                use std::os::fd::AsRawFd as _;
                let fd = a.file.as_raw_fd();
                let win = libc::winsize {
                    ws_row: size.num_lines,
                    ws_col: size.num_cols,
                    ws_xpixel: size.num_cols * size.cell_width,
                    ws_ypixel: size.num_lines * size.cell_height,
                };
                // SAFETY: `ioctl` with the struct it expects, on the pty this owns.
                unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &win) };
                // The screen started empty here: the first fit asks the
                // program to draw it again, even at the size it had, when
                // the kernel sends nothing.
                if std::mem::take(&mut a.redraw) {
                    // SAFETY: as above, then signalling the pty's foreground process group.
                    unsafe {
                        let group = libc::tcgetpgrp(fd);
                        if group > 0 {
                            libc::killpg(group, libc::SIGWINCH);
                        }
                    }
                }
            }
        }
    }
}

/// A shell running on a pty: the screen it draws on, and the pty thread's
/// inbox. Dropping it ends the thread, which hangs up the shell.
pub(super) struct Shell {
    term: Arc<FairMutex<Term<Listener>>>,
    sender: EventLoopSender,
    events: Option<UnboundedReceiver<ShellEvent>>,
    /// The pty's master side and the shell's process id, to hand them over
    /// across a restart. The pty thread owns the descriptor.
    #[cfg(unix)]
    handle: (std::os::fd::RawFd, i32),
}

impl Shell {
    /// Starts the user's login shell in `cwd`, `size` columns by lines.
    pub(super) fn start(cwd: PathBuf, size: (usize, usize), cell: Size<Pixels>) -> anyhow::Result<Self> {
        let options = tty::Options {
            shell: None,
            working_directory: Some(cwd),
            drain_on_exit: false,
            // FORCE_HYPERLINK: programs that check a list of terminals before
            // writing links (Claude Code, through `supports-hyperlinks`) don't know codey.
            env: [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "codey"), ("FORCE_HYPERLINK", "1")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let pty = tty::new(&options, window_size(size, cell), 0)?;
        #[cfg(unix)]
        let pty = AnyPty::Started(pty);
        Self::run(pty, size)
    }

    /// Takes over a shell handed over across a restart (see `restart.rs`):
    /// its pty's master side `fd`, its process `pid`, last `size`.
    #[cfg(unix)]
    pub(super) fn adopt(fd: std::os::fd::RawFd, pid: i32, size: (usize, usize)) -> anyhow::Result<Self> {
        Self::run(AnyPty::Adopted(Adopted::new(fd, pid)?), size)
    }

    #[cfg(unix)]
    fn run(pty: AnyPty, size: (usize, usize)) -> anyhow::Result<Self> {
        let (tx, events) = unbounded();
        let listener = Listener(tx);
        let config = Config { scrolling_history: SCROLLBACK, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &TermSize::new(size.0, size.1), listener.clone())));
        use std::os::fd::AsRawFd as _;
        let handle = (pty.file().as_raw_fd(), pty.pid());
        let pty = TappedPty::new(pty, listener.clone())?;
        let event_loop = EventLoop::new(term.clone(), listener, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();
        Ok(Self { term, sender, events: Some(events), handle })
    }

    #[cfg(not(unix))]
    fn run(pty: tty::Pty, size: (usize, usize)) -> anyhow::Result<Self> {
        let (tx, events) = unbounded();
        let listener = Listener(tx);
        let config = Config { scrolling_history: SCROLLBACK, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &TermSize::new(size.0, size.1), listener.clone())));
        let event_loop = EventLoop::new(term.clone(), listener, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();
        Ok(Self { term, sender, events: Some(events) })
    }

    fn send(&self, msg: Msg) {
        let _ = self.sender.send(msg);
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.send(Msg::Input(bytes.into()));
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.send(Msg::Shutdown);
    }
}

fn window_size(size: (usize, usize), cell: Size<Pixels>) -> WindowSize {
    WindowSize {
        num_cols: size.0 as u16,
        num_lines: size.1 as u16,
        cell_width: f32::from(cell.width) as u16,
        cell_height: f32::from(cell.height) as u16,
    }
}

/// Size the first shell starts at, before the tab is laid out.
pub(super) const START_SIZE: (usize, usize) = (80, 24);
pub(super) const START_CELL: Size<Pixels> = Size { width: px(8.), height: px(16.) };

pub(super) struct TerminalView {
    cwd: PathBuf,
    shell: Shell,
    focus: FocusHandle,
    /// Columns and lines the pty was last told, and the cell size then.
    size: (usize, usize),
    cell: Size<Pixels>,
    /// The shell exited; Enter starts a new one.
    exited: bool,
    /// Why the last restart failed.
    restart_error: Option<SharedString>,
    /// Where the rows are drawn, from the last layout.
    grid: Bounds<Pixels>,
    /// The left button went down in the terminal and hasn't come up: moves extend the selection.
    selecting: bool,
    /// Where the mouse last was while selecting, for scrolling past an edge.
    drag_at: Point<Pixels>,
    /// Scrolling while the mouse is held above or below the rows.
    autoscroll: Option<Task<()>>,
    /// What programs reported with OSC 7501.
    status: Records,
    /// The window title the program last set (OSC 0/2), shown as the tab's name.
    title: Option<SharedString>,
    /// The last message a program reported (OSC 7501's msg), kept after the report that carried it ends.
    message: Option<SharedString>,
    /// With `CODEY_STATUS_LOG` set: the file reports are appended to, and when the view started.
    status_log: Option<(std::fs::File, std::time::Instant)>,
    /// Scrolling not yet a whole line (a trackpad moves a few pixels at a time).
    scroll_px: Pixels,
    /// The button the program was told went down, while it is held (mouse reporting).
    reporting: Option<MouseButton>,
    /// The cell (column, line) the program last heard about, so a move within it says nothing.
    reported_at: Option<(usize, usize)>,
    /// The scrollbar's track, right of the rows, from the last layout.
    bar: Bounds<Pixels>,
    /// Dragging the scrollbar's thumb: how far below the thumb's top it was grabbed.
    bar_grab: Option<Pixels>,
    /// The link under the mouse while ⌘ is held, underlined and followed on click.
    link: Option<Hover>,
    /// Where the mouse last was over the rows, to find a link when ⌘ goes down.
    mouse_at: Option<Point<Pixels>>,
    _events: Task<()>,
}

/// The view's status changed: what [`TerminalView::status`], [`TerminalView::message`] or [`TerminalView::title`] gives.
pub(super) struct StatusChanged;

impl EventEmitter<StatusChanged> for TerminalView {}

impl EventEmitter<TerminalEvent> for TerminalView {}

/// How often the view scrolls while a selection is dragged past an edge.
const AUTOSCROLL_EVERY: Duration = Duration::from_millis(50);

/// Behind selected cells: a muted blue (VS Code's) that reads on black and under any text colour.
const SELECTION: u32 = 0x264f78;

impl TerminalView {
    /// A view of `shell`, started in `cwd` with `Shell::start`. The shell is
    /// started first so that a failure can be shown instead of the tab.
    pub(super) fn new(cwd: PathBuf, mut shell: Shell, cx: &mut Context<Self>) -> Self {
        let events = Self::listen(shell.events.take(), cx);
        let size = {
            let term = shell.term.lock();
            (term.columns(), term.screen_lines())
        };
        Self {
            cwd,
            shell,
            focus: cx.focus_handle(),
            size,
            cell: START_CELL,
            exited: false,
            restart_error: None,
            grid: Bounds::default(),
            selecting: false,
            drag_at: Point::default(),
            autoscroll: None,
            status: Records::default(),
            title: None,
            message: None,
            status_log: open_status_log(),
            scroll_px: px(0.),
            reporting: None,
            reported_at: None,
            bar: Bounds::default(),
            bar_grab: None,
            link: None,
            mouse_at: None,
            _events: events,
        }
    }

    fn listen(rx: Option<UnboundedReceiver<ShellEvent>>, cx: &mut Context<Self>) -> Task<()> {
        let Some(mut rx) = rx else { return Task::ready(()) };
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                // Take whatever else is queued, so a burst of output redraws once.
                let mut batch = vec![event];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let alive = this.update(cx, |this, cx| {
                    for event in batch {
                        this.on_event(event, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    pub(super) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The shell's pty and process id and the size it was last told, to hand
    /// over across a restart; `None` once the shell has exited.
    #[cfg(unix)]
    pub(super) fn handoff(&self) -> Option<(std::os::fd::RawFd, i32, (usize, usize))> {
        (!self.exited).then_some((self.shell.handle.0, self.shell.handle.1, self.size))
    }

    /// A new shell in place of one that exited, at the current size.
    fn restart(&mut self, cx: &mut Context<Self>) {
        match Shell::start(self.cwd.clone(), self.size, self.cell) {
            Ok(mut shell) => {
                self._events = Self::listen(shell.events.take(), cx);
                self.shell = shell;
                self.exited = false;
                self.restart_error = None;
            }
            Err(err) => self.restart_error = Some(format!("Can't start a shell: {err}").into()),
        }
        cx.notify();
    }

    /// The record that most needs the user, if any program reported one.
    pub(super) fn status(&self) -> Option<&Record> {
        self.status.summary()
    }

    /// The last message a program reported, if any: it stays after the program reports `done`.
    pub(super) fn message(&self) -> Option<&SharedString> {
        self.message.as_ref()
    }

    /// The window title the program in the terminal set, if any.
    pub(super) fn title(&self) -> Option<&SharedString> {
        self.title.as_ref()
    }

    fn set_title(&mut self, title: Option<&str>, cx: &mut Context<Self>) {
        let title = title
            .map(|t| t.chars().filter(|c| !c.is_control()).collect::<String>())
            .filter(|t| !t.trim().is_empty())
            .map(SharedString::from);
        if title != self.title {
            self.title = title;
            cx.emit(StatusChanged);
        }
    }

    fn update_status(&mut self, change: impl FnOnce(&mut Records) -> bool, cx: &mut Context<Self>) {
        if change(&mut self.status) {
            let message = self.status.summary().and_then(|r| r.msg.as_deref()).filter(|m| !m.trim().is_empty());
            if let Some(message) = message {
                self.message = Some(message.chars().filter(|c| !c.is_control()).collect::<String>().into());
            } else if self.exited {
                self.message = None;
            }
            cx.emit(StatusChanged);
        }
    }

    /// Appends a line to the status log, if there is one.
    fn log_status(&mut self, line: &str) {
        use std::io::Write as _;
        if let Some((file, started)) = &mut self.status_log {
            let _ = writeln!(file, "{:9.3}s  {line}", started.elapsed().as_secs_f64());
        }
    }

    fn on_event(&mut self, event: ShellEvent, cx: &mut Context<Self>) {
        let event = match event {
            ShellEvent::Term(event) => event,
            ShellEvent::Status(Signal::Raw(body)) => return self.log_status(&format!("7501;{body}")),
            ShellEvent::Status(Signal::Query) => {
                self.log_status("  (a query: answered)");
                return self.shell.write(program_status::QUERY_REPLY);
            }
            ShellEvent::Status(signal) => {
                if let Signal::Report(report) = &signal {
                    self.log_status(&format!("  parsed: {report:?}"));
                }
                return self.update_status(|s| s.apply(signal), cx);
            }
        };
        match &event {
            Event::Title(title) => self.log_status(&format!("title: {title:?}")),
            Event::ResetTitle => self.log_status("title reset"),
            Event::Bell => self.log_status("bell"),
            _ => {}
        }
        match event {
            Event::PtyWrite(text) => self.shell.write(text.into_bytes()),
            Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Event::ClipboardLoad(_, format) => {
                let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                self.shell.write(format(&text).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => self.shell.write(format(window_size(self.size, self.cell)).into_bytes()),
            Event::Title(title) => self.set_title(Some(&title), cx),
            Event::ResetTitle => self.set_title(None, cx),
            Event::ChildExit(_) | Event::Exit => {
                self.exited = true;
                self.set_title(None, cx);
                self.update_status(Records::program_ended, cx);
            }
            Event::Wakeup => self.recheck_link(cx),
            _ => {}
        }
    }

    /// Fits the terminal to `bounds`, telling the shell if that changes its size.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell: Size<Pixels>) {
        let (bounds, bar) = split_bar(bounds);
        (self.grid, self.bar) = (bounds, bar);
        let cols = ((bounds.size.width / cell.width).floor() as usize).max(2);
        let lines = ((bounds.size.height / cell.height).floor() as usize).max(1);
        if (cols, lines) == self.size && cell == self.cell {
            return;
        }
        (self.size, self.cell) = ((cols, lines), cell);
        self.shell.term.lock().resize(TermSize::new(cols, lines));
        self.shell.send(Msg::Resize(window_size(self.size, cell)));
    }

    fn write(&mut self, bytes: impl Into<Cow<'static, [u8]>>) {
        // Typing returns to the bottom and drops the selection, as in other terminals.
        let mut term = self.shell.term.lock();
        term.scroll_display(Scroll::Bottom);
        term.selection = None;
        drop(term);
        self.shell.write(bytes);
    }

    /// The cell under `position`, clamped to the rows shown, and which half
    /// of it: a selection starting in a cell's right half leaves that cell out.
    fn cell_at(&self, position: Point<Pixels>, display_offset: usize) -> (GridPoint, Side) {
        let x = (position.x - self.grid.origin.x) / self.cell.width;
        let y = (position.y - self.grid.origin.y) / self.cell.height;
        let (cols, lines) = self.size;
        let col = (x.max(0.) as usize).min(cols - 1);
        let line = (y.max(0.) as usize).min(lines - 1);
        let side = if x < 0. || (x >= 0. && x.fract() < 0.5 && (x as usize) < cols) { Side::Left } else { Side::Right };
        (viewport_to_point(display_offset, GridPoint::new(line, Column(col))), side)
    }

    /// The visible cell under `position`, (column, line) from the top left,
    /// clamped to the rows shown.
    fn viewport_cell(&self, position: Point<Pixels>) -> (usize, usize) {
        let x = (position.x - self.grid.origin.x) / self.cell.width;
        let y = (position.y - self.grid.origin.y) / self.cell.height;
        let (cols, lines) = self.size;
        ((x.max(0.) as usize).min(cols - 1), (y.max(0.) as usize).min(lines - 1))
    }

    /// Whether the mouse goes to the program: it asked for mouse reports and
    /// Shift, the override, isn't held.
    fn reports_mouse(&self, modifiers: &Modifiers) -> bool {
        !self.exited && !modifiers.shift && self.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// Tells the program about the mouse at `position`, if the encoding can say it.
    fn report(&mut self, button: Report, position: Point<Pixels>, modifiers: &Modifiers) {
        let at = self.viewport_cell(position);
        self.reported_at = Some(at);
        if let Some(bytes) = mouse_report(button, at, modifiers, self.mode()) {
            self.shell.write(bytes);
        }
    }

    /// A button pressed over the terminal. Left also selects, unless the
    /// program takes the mouse.
    fn button_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        // ⌘-click on a link opens it, even in a program that takes the mouse.
        if event.button == MouseButton::Left && event.modifiers.secondary(cx) && !self.bar.contains(&event.position) {
            self.hover(Some(event.position), &event.modifiers, cx);
            if let Some(link) = self.link.take() {
                // Dropped now: the Code tab is shown, so ⌘ going up won't reach the terminal.
                cx.emit(TerminalEvent::OpenLink(link.uri()));
                cx.notify();
                return;
            }
            // ⌘-click is codey's: a program that takes the mouse never sees it.
            if self.reports_mouse(&event.modifiers) {
                return;
            }
        }
        if self.bar.contains(&event.position) {
            if event.button == MouseButton::Left {
                self.bar_down(event.position, cx);
            }
        } else if self.reports_mouse(&event.modifiers) {
            if self.reporting.is_none() {
                self.shell.term.lock().selection = None;
                self.reporting = Some(event.button);
                self.report(Report::Press(event.button), event.position, &event.modifiers);
            }
            cx.notify();
        } else if event.button == MouseButton::Left {
            self.mouse_down(event, cx);
        }
    }

    /// The thumb's top and height in the track, as the view is now.
    fn thumb(&self) -> (Pixels, Pixels) {
        let term = self.shell.term.lock();
        let grid = term.grid();
        thumb(self.bar.size.height, grid.screen_lines(), grid.history_size(), grid.display_offset())
    }

    /// The left button down on the scrollbar: grab the thumb, or move it so
    /// its middle is under the pointer and grab it there.
    fn bar_down(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let y = position.y - self.bar.top();
        let (top, height) = self.thumb();
        let grab = if y >= top && y < top + height { y - top } else { height / 2. };
        self.bar_grab = Some(grab);
        self.bar_drag(y - grab, cx);
    }

    /// Scrolls so the thumb's top is `top` below the track's.
    fn bar_drag(&mut self, top: Pixels, cx: &mut Context<Self>) {
        let mut term = self.shell.term.lock();
        let (lines, history, now) = (term.grid().screen_lines(), term.grid().history_size(), term.grid().display_offset());
        let offset = offset_for_thumb(top, self.bar.size.height, lines, history);
        if offset != now {
            term.scroll_display(Scroll::Delta(offset as i32 - now as i32));
            cx.notify();
        }
    }

    /// The mouse moved anywhere in the window (a drag goes on outside the terminal).
    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(grab) = self.bar_grab {
            self.bar_drag(event.position.y - self.bar.top() - grab, cx);
            return;
        }
        let over = (event.pressed_button.is_none() && self.grid.contains(&event.position)).then_some(event.position);
        self.hover(over, &event.modifiers, cx);
        if self.selecting {
            if event.pressed_button == Some(MouseButton::Left) {
                self.drag_to(event.position, cx);
            }
            return;
        }
        let mode = self.mode();
        let motion = match self.reporting {
            Some(_) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
            // Moves without a button only over the rows, and only when asked (1003).
            None => mode.contains(TermMode::MOUSE_MOTION) && self.grid.contains(&event.position),
        };
        if !motion || self.exited || self.reported_at == Some(self.viewport_cell(event.position)) {
            return;
        }
        self.report(Report::Move(self.reporting), event.position, &event.modifiers);
    }

    /// Finds the link under the mouse at `at` (None: not over the rows) while
    /// ⌘ is held, to underline it: a program's OSC 8 link, else a `path:line`
    /// or web address in the text. Reads one line and stats one word, so it
    /// costs next to nothing.
    fn hover(&mut self, at: Option<Point<Pixels>>, modifiers: &Modifiers, cx: &mut Context<Self>) {
        self.mouse_at = at;
        let link = at.filter(|_| modifiers.secondary(cx) && !self.exited).and_then(|at| self.link_at(at));
        self.set_link(link, cx);
    }

    /// The link under `at`, if any.
    fn link_at(&self, at: Point<Pixels>) -> Option<Hover> {
        let term = self.shell.term.lock();
        let (col, line) = self.viewport_cell(at);
        let point = viewport_to_point(term.grid().display_offset(), GridPoint::new(line, Column(col)));
        match term.grid()[point].hyperlink() {
            Some(link) => Some(Hover::Program(link)),
            None => text_link(&term, point, &self.cwd),
        }
    }

    /// The text moved under a held ⌘ (output, scrolling): look again, so an
    /// underline found in plain text never sits on other text.
    fn recheck_link(&mut self, cx: &mut Context<Self>) {
        if let (Some(_), Some(at)) = (&self.link, self.mouse_at) {
            let link = self.link_at(at);
            self.set_link(link, cx);
        }
    }

    fn set_link(&mut self, link: Option<Hover>, cx: &mut Context<Self>) {
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    /// ⌘ went down or up with the mouse still: underline or drop the link under it.
    fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.hover(self.mouse_at, &event.modifiers, cx);
    }

    /// A button released anywhere in the window.
    fn button_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.bar_grab.is_some() && event.button == MouseButton::Left {
            self.bar_grab = None;
            cx.notify();
        } else if self.reporting == Some(event.button) {
            self.reporting = None;
            if !self.exited {
                self.report(Report::Release(event.button), event.position, &event.modifiers);
            }
        } else if event.button == MouseButton::Left {
            self.mouse_up(cx);
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let mut term = self.shell.term.lock();
        let (point, side) = self.cell_at(event.position, term.grid().display_offset());
        match &mut term.selection {
            // Shift-click moves the end of the selection there.
            Some(selection) if event.modifiers.shift => selection.update(point, side),
            selection => {
                let ty = match event.click_count {
                    2 => SelectionType::Semantic,
                    n if n >= 3 => SelectionType::Lines,
                    _ if event.modifiers.alt => SelectionType::Block,
                    _ => SelectionType::Simple,
                };
                *selection = Some(Selection::new(ty, point, side));
            }
        }
        drop(term);
        self.selecting = true;
        self.drag_at = event.position;
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.drag_at = position;
        self.extend_selection();
        if self.edge_direction() != 0 && self.autoscroll.is_none() {
            self.autoscroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTOSCROLL_EVERY).await;
                    let more = this.update(cx, |this, cx| this.autoscroll_step(cx)).unwrap_or(false);
                    if !more {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    /// 1 while the mouse is held above the rows (scroll back), -1 below, else 0.
    fn edge_direction(&self) -> i32 {
        if !self.selecting {
            0
        } else if self.drag_at.y < self.grid.top() {
            1
        } else if self.drag_at.y >= self.grid.top() + self.cell.height * self.size.1 as f32 {
            -1
        } else {
            0
        }
    }

    /// One step of scrolling past an edge. False once the mouse is back
    /// over the rows or released, which ends the task.
    fn autoscroll_step(&mut self, cx: &mut Context<Self>) -> bool {
        let direction = self.edge_direction();
        if direction == 0 {
            self.autoscroll = None;
            return false;
        }
        self.shell.term.lock().scroll_display(Scroll::Delta(direction));
        self.extend_selection();
        cx.notify();
        true
    }

    fn extend_selection(&mut self) {
        let mut term = self.shell.term.lock();
        let (point, side) = self.cell_at(self.drag_at, term.grid().display_offset());
        if let Some(selection) = &mut term.selection {
            selection.update(point, side);
        }
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        self.selecting = false;
        self.autoscroll = None;
        // A click without a drag selects nothing, and clears what was selected.
        let mut term = self.shell.term.lock();
        if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
            term.selection = None;
        }
        cx.notify();
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.shell.term.lock().selection_to_string();
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn mode(&self) -> TermMode {
        *self.shell.term.lock().mode()
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.exited {
            if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                self.restart(cx);
                cx.stop_propagation();
            }
            return;
        }
        let Some(bytes) = key_bytes(&event.keystroke, self.mode()) else {
            return;
        };
        self.write(bytes);
        // The user is back: a result shown as done or failed has been seen.
        self.update_status(Records::seen, cx);
        cx.stop_propagation();
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        if self.exited {
            return;
        }
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bytes =
            if self.mode().contains(TermMode::BRACKETED_PASTE) { format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")) } else { text };
        self.write(bytes.into_bytes());
    }

    fn scroll(&mut self, event: &ScrollEvent, line_height: Pixels, cx: &mut Context<Self>) {
        if event.touch_phase == TouchPhase::Started {
            self.scroll_px = px(0.);
        }
        let lines = whole_lines(&mut self.scroll_px, event.delta.pixel_delta(line_height).y, line_height);
        if lines == 0 {
            return;
        }
        let mode = self.mode();
        if self.reports_mouse(&event.modifiers) {
            // The program scrolls itself (Claude Code's fullscreen mode, vim, less): one report a line.
            let button = if lines > 0 { Report::WheelUp } else { Report::WheelDown };
            for _ in 0..lines.unsigned_abs() {
                self.report(button, event.position, &event.modifiers);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !event.modifiers.shift {
            // Full-screen programs without mouse reporting get arrow keys.
            let key: &[u8] = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
            let bytes: Vec<u8> = key.iter().copied().cycle().take(key.len() * lines.unsigned_abs() as usize).collect();
            self.shell.write(bytes);
        } else {
            self.shell.term.lock().scroll_display(Scroll::Delta(lines));
            self.recheck_link(cx);
            cx.notify();
        }
    }
}

/// Adds `dy` to the scrolling not yet applied and takes out the whole lines
/// in it, so a trackpad's small moves add up instead of rounding to nothing.
fn whole_lines(pending: &mut Pixels, dy: Pixels, line_height: Pixels) -> i32 {
    // A change of direction starts afresh.
    if (*pending > px(0.) && dy < px(0.)) || (*pending < px(0.) && dy > px(0.)) {
        *pending = px(0.);
    }
    *pending += dy;
    let lines = (*pending / line_height).trunc() as i32;
    *pending -= line_height * lines as f32;
    lines
}

/// What a mouse report says happened.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Report {
    Press(MouseButton),
    Release(MouseButton),
    /// A move, with the button held if any.
    Move(Option<MouseButton>),
    WheelUp,
    WheelDown,
}

/// The bytes xterm sends to report the mouse at `(col, line)` (from 0), in
/// the encoding the program asked for: SGR (1006), UTF-8 (1005) or the
/// original X10 bytes. `None` when the old encodings can't reach the cell
/// or for a button they have no code for.
fn mouse_report(report: Report, (col, line): (usize, usize), modifiers: &Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let code = |button: MouseButton| match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    };
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let (mut button, released) = match report {
        Report::Press(b) => (code(b)?, false),
        // Only SGR says which button came up.
        Report::Release(b) => (if sgr { code(b)? } else { 3 }, true),
        Report::Move(Some(b)) => (code(b)? + 32, false),
        Report::Move(None) => (3 + 32, false),
        Report::WheelUp => (64, false),
        Report::WheelDown => (65, false),
    };
    button += 4 * modifiers.shift as u8 + 8 * modifiers.alt as u8 + 16 * modifiers.control as u8;
    let (x, y) = (col + 1, line + 1);
    if sgr {
        let end = if released { 'm' } else { 'M' };
        return Some(format!("\x1b[<{button};{x};{y}{end}").into_bytes());
    }
    let mut out = b"\x1b[M".to_vec();
    out.push(32 + button);
    for v in [x, y] {
        let v = 32 + v;
        if mode.contains(TermMode::UTF8_MOUSE) {
            out.extend(char::from_u32(v as u32).filter(|_| v < 2048)?.to_string().as_bytes());
        } else {
            out.push(u8::try_from(v).ok()?);
        }
    }
    Some(out)
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = font(super::code_font(cx));
        let font_size = cx.theme().mono_font_size;
        let cell = cell_size(&font, font_size, window);
        let background: Hsla = rgb(BACKGROUND).into();
        let view = cx.entity();
        let exited = self.exited.then(|| {
            div()
                .absolute()
                .bottom_2()
                .right_3()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(self.restart_error.clone().unwrap_or_else(|| "The shell exited. Press Enter to start a new one.".into()))
        });
        div()
            .id("terminal")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(background)
            .p_1()
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            // An I-beam over the text, since dragging selects it; an arrow
            // while the program takes the mouse.
            // A hand over a link while ⌘ is held.
            .map(|this| {
                if self.link.is_some() {
                    this.cursor_pointer()
                } else if self.reports_mouse(&Modifiers::default()) {
                    this.cursor_default()
                } else {
                    this.cursor_text()
                }
            })
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::button_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::button_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::button_down))
            .on_scroll(cx.listener(move |this, event, _, cx| this.scroll(event, cell.height, cx)))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        view.update(cx, |this, _| this.fit(bounds, cell));
                        view.clone()
                    },
                    move |bounds, view, window, cx| {
                        // A drag goes on outside the terminal, so these listen to the whole window.
                        let moved = view.downgrade();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let _ = moved.update(cx, |this, cx| this.mouse_moved(event, cx));
                            }
                        });
                        let released = view.downgrade();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let _ = released.update(cx, |this, cx| this.button_up(event, cx));
                            }
                        });
                        let focused = view.read(cx).focus.is_focused(window);
                        let dragging_bar = view.read(cx).bar_grab.is_some();
                        let link = view.read(cx).link.clone();
                        let term = view.read(cx).shell.term.clone();
                        let term = term.lock();
                        let (grid, bar) = split_bar(bounds);
                        paint(&term, grid, cell, &font, font_size, focused, link.as_ref(), window, cx);
                        paint_bar(&term, bar, dragging_bar, window);
                    },
                )
                .size_full(),
            )
            // An arrow over the scrollbar, which the canvas paints at the right edge.
            .child(div().absolute().top_1().bottom_1().right_1().w(SCROLLBAR_WIDTH).cursor_default())
            .children(exited)
    }
}

/// Set to a file path, the terminal appends every OSC 7501 report a program
/// sends, as written and as parsed, and the window titles and bells, to it.
const STATUS_LOG: &str = "CODEY_STATUS_LOG";

fn open_status_log() -> Option<(std::fs::File, std::time::Instant)> {
    let path = std::env::var_os(STATUS_LOG)?;
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
    Some((file, std::time::Instant::now()))
}

/// A link under the mouse while ⌘ is held.
#[derive(Clone, PartialEq)]
enum Hover {
    /// One a program wrote (OSC 8): every cell carrying it is underlined.
    Program(Hyperlink),
    /// A `path:line` or web address found in the text, from `start` to `end`
    /// (the cells, inclusive, perhaps on several wrapped rows).
    Text { start: GridPoint, end: GridPoint, uri: String },
}

impl Hover {
    /// What the window opens: the program's URI as written, or one made for the text.
    fn uri(&self) -> String {
        match self {
            Hover::Program(link) => link.uri().to_string(),
            Hover::Text { uri, .. } => uri.clone(),
        }
    }
}

/// How many rows a wrapped line is read across, up and down, to find a link.
const WRAPPED_ROWS: i32 = 8;

/// The link written as text around `point`: its line is read, wrapped rows
/// joined, and the word under the pointer checked with [`link::find_in_text`].
fn text_link(term: &Term<Listener>, point: GridPoint, cwd: &Path) -> Option<Hover> {
    let grid = term.grid();
    let last = Column(grid.columns() - 1);
    let wraps = |line: Line| grid[line][last].flags.contains(Flags::WRAPLINE);
    let mut first = point.line;
    while first > grid.topmost_line() && point.line - first < WRAPPED_ROWS && wraps(first - 1) {
        first -= 1;
    }
    let mut end = point.line;
    while end < grid.bottommost_line() && end - point.line < WRAPPED_ROWS && wraps(end) {
        end += 1;
    }
    // One char per cell, the spacer after a wide character left out.
    let (mut text, mut points) = (Vec::new(), Vec::new());
    let mut at = None;
    for line in first.0..=end.0 {
        for col in 0..grid.columns() {
            let p = GridPoint::new(Line(line), Column(col));
            let cell = &grid[p];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if p == point {
                at = Some(text.len());
            }
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            points.push(p);
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let (range, target) = link::find_in_text(&text, at?, cwd, home.as_deref())?;
    Some(Hover::Text { start: points[range.start], end: points[range.end - 1], uri: link::uri(&target) })
}

/// A character cell: the code font's advance, and a line height to match the editor's.
fn cell_size(font: &Font, font_size: Pixels, window: &Window) -> Size<Pixels> {
    let text = window.text_system();
    let id = text.resolve_font(font);
    let width = text.advance(id, font_size, 'm').map(|s| s.width).unwrap_or(font_size * 0.6);
    size(width, (font_size * 1.4).round())
}

/// One run of cells with the same look, painted as one shaped line.
struct Run {
    col: usize,
    cells: usize,
    text: String,
    fg: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
}

#[allow(clippy::too_many_arguments)]
fn paint(
    term: &Term<Listener>,
    bounds: Bounds<Pixels>,
    cell: Size<Pixels>,
    font: &Font,
    font_size: Pixels,
    focused: bool,
    link: Option<&Hover>,
    window: &mut Window,
    cx: &mut App,
) {
    let palette = Palette::new(term);
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let cursor = content.cursor;
    let show_cursor = cursor.shape != CursorShape::Hidden && content.mode.contains(TermMode::SHOW_CURSOR);
    let cursor_at = (cursor.point.line.0 + offset, cursor.point.column.0);
    let caret: Hsla = rgb(CURSOR).into();
    let selection = content.selection;
    let selected_bg: Hsla = rgb(SELECTION).into();

    let lines = term.screen_lines();
    let mut rows: Vec<Vec<Run>> = (0..lines).map(|_| Vec::new()).collect();
    let mut quads: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
    let origin = bounds.origin;
    let cell_bounds = |line: usize, col: usize, cells: usize| {
        Bounds::new(
            point(origin.x + cell.width * col as f32, origin.y + cell.height * line as f32),
            size(cell.width * cells as f32, cell.height),
        )
    };

    for indexed in content.display_iter {
        let line = indexed.point.line.0 + offset;
        if line < 0 || line as usize >= lines {
            continue;
        }
        let line = line as usize;
        let col = indexed.point.column.0;
        let flags = indexed.cell.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let wide = if flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
        let (mut fg, mut bg) = (palette.color(indexed.cell.fg, flags), palette.color(indexed.cell.bg, Flags::empty()));
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if flags.contains(Flags::DIM) {
            fg = fg.opacity(0.7);
        }
        if selection.is_some_and(|s| s.contains(indexed.point)) {
            bg = selected_bg;
        }
        let is_cursor = show_cursor && (line as i32, col) == cursor_at;
        if is_cursor && focused && cursor.shape == CursorShape::Block {
            bg = caret;
            fg = palette.background;
        }
        if bg != palette.background {
            match quads.last_mut() {
                Some((b, c)) if *c == bg && b.top() == cell_bounds(line, col, 1).top() && b.right() == cell_bounds(line, col, 1).left() => {
                    b.size.width += cell.width * wide as f32;
                }
                _ => quads.push((cell_bounds(line, col, wide), bg)),
            }
        }
        if is_cursor && !(focused && cursor.shape == CursorShape::Block) {
            let b = cell_bounds(line, col, wide);
            let mark = match cursor.shape {
                CursorShape::Underline => Bounds::new(point(b.left(), b.bottom() - px(2.)), size(b.size.width, px(2.))),
                CursorShape::Beam => Bounds::new(b.origin, size(px(2.), b.size.height)),
                _ => b,
            };
            quads.push((mark, caret.opacity(if focused { 1. } else { 0.5 })));
        }
        let c = if flags.contains(Flags::HIDDEN) || indexed.cell.c == '\0' { ' ' } else { indexed.cell.c };
        let bold = flags.contains(Flags::BOLD);
        let italic = flags.contains(Flags::ITALIC);
        // The hovered link's cells: every cell carrying it, so a link that wraps is underlined whole.
        let underline = flags.intersects(Flags::ALL_UNDERLINES)
            || match link {
                Some(Hover::Program(l)) => indexed.cell.hyperlink().as_ref() == Some(l),
                Some(Hover::Text { start, end, .. }) => (*start..=*end).contains(&indexed.point),
                None => false,
            };
        let row = &mut rows[line];
        // Wide characters get a run of their own, two cells wide, so the grid stays aligned.
        match row.last_mut() {
            Some(run)
                if wide == 1
                    && run.text.len() == run.cells
                    && run.col + run.cells == col
                    && run.fg == fg
                    && run.bold == bold
                    && run.italic == italic
                    && run.underline == underline
                    && c.is_ascii() =>
            {
                run.text.push(c);
                run.cells += 1;
            }
            _ => row.push(Run { col, cells: wide, text: c.to_string(), fg, bold, italic, underline }),
        }
        if let Some(extra) = indexed.cell.zerowidth() {
            let run = rows[line].last_mut().expect("just pushed");
            run.text.extend(extra);
        }
    }

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for (b, color) in quads {
            window.paint_quad(fill(b, color));
        }
        let text = window.text_system().clone();
        for (line, runs) in rows.into_iter().enumerate() {
            for run in runs {
                if run.text.trim().is_empty() {
                    continue;
                }
                let mut f = font.clone();
                if run.bold {
                    f.weight = FontWeight::BOLD;
                }
                if run.italic {
                    f.style = FontStyle::Italic;
                }
                let style = TextRun {
                    len: run.text.len(),
                    font: f,
                    color: run.fg,
                    background_color: None,
                    underline: run.underline.then(|| UnderlineStyle { thickness: px(1.), color: Some(run.fg), wavy: false }),
                    strikethrough: None,
                };
                let chars = run.text.chars().count().max(1);
                // Every glyph exactly one cell (two for a wide character) wide.
                let advance = cell.width * (run.cells as f32 / chars as f32);
                let shaped = text.shape_line(run.text.into(), font_size, &[style], Some(advance));
                let at = cell_bounds(line, run.col, 1).origin;
                let _ = shaped.paint(at, cell.height, TextAlign::Left, None, window, cx);
            }
        }
    });
}

/// The scrollbar's width, right of the rows; always shown.
const SCROLLBAR_WIDTH: Pixels = px(12.);
/// The thumb never gets shorter than this, so it stays easy to grab in long scrollback.
const THUMB_MIN: Pixels = px(24.);

/// `bounds` split into the rows' area and the scrollbar's track right of it.
fn split_bar(bounds: Bounds<Pixels>) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let width = (bounds.size.width - SCROLLBAR_WIDTH).max(px(0.));
    let grid = Bounds::new(bounds.origin, size(width, bounds.size.height));
    let bar = Bounds::new(point(bounds.origin.x + width, bounds.origin.y), size(bounds.size.width - width, bounds.size.height));
    (grid, bar)
}

/// The thumb's top (from the track's) and height: the screen's share of
/// scrollback plus screen, at the view's place in it (`offset` lines up from
/// the bottom). With no scrollback (a new shell, a full-screen program) it
/// fills the track.
fn thumb(track: Pixels, lines: usize, history: usize, offset: usize) -> (Pixels, Pixels) {
    let total = (lines + history).max(1) as f32;
    let height = (track * (lines as f32 / total)).max(THUMB_MIN.min(track));
    let room = track - height;
    let top = if history == 0 { px(0.) } else { room * (1. - offset.min(history) as f32 / history as f32) };
    (top, height)
}

/// The view's offset (lines up from the bottom) that puts the thumb's top at
/// `top` below the track's, clamped to the scrollback there is.
fn offset_for_thumb(top: Pixels, track: Pixels, lines: usize, history: usize) -> usize {
    let (_, height) = thumb(track, lines, history, 0);
    let room = track - height;
    if history == 0 || room <= px(0.) {
        return 0;
    }
    let from_bottom = 1. - (top / room).clamp(0., 1.);
    (from_bottom * history as f32).round() as usize
}

/// The scrollbar: a faint track and a light thumb, brighter while dragged.
fn paint_bar(term: &Term<Listener>, bar: Bounds<Pixels>, dragging: bool, window: &mut Window) {
    let grid = term.grid();
    let (top, height) = thumb(bar.size.height, grid.screen_lines(), grid.history_size(), grid.display_offset());
    let white: Hsla = rgb(0xffffff).into();
    window.paint_quad(fill(bar, white.opacity(0.04)));
    let inset = px(3.);
    let thumb = Bounds::new(point(bar.origin.x + inset, bar.origin.y + top), size((bar.size.width - inset * 2.).max(px(2.)), height));
    window.paint_quad(fill(thumb, white.opacity(if dragging { 0.5 } else { 0.3 })).corner_radii(px(3.)));
}

/// The terminal is black in light and dark mode alike, with white text (as iTerm2 draws it).
const BACKGROUND: u32 = 0x000000;
const FOREGROUND: u32 = 0xffffff;
const CURSOR: u32 = 0xffffff;

/// The terminal's colours: light text on black, a fixed ANSI palette, and
/// whatever the program changed with OSC 4/10/11.
struct Palette {
    foreground: Hsla,
    background: Hsla,
    set: alacritty_terminal::term::color::Colors,
}

impl Palette {
    fn new(term: &Term<Listener>) -> Self {
        let set = *term.colors();
        let rgb_of = |c: Option<Rgb>, fallback: u32| c.map(to_hsla).unwrap_or_else(|| rgb(fallback).into());
        Self {
            foreground: rgb_of(set[NamedColor::Foreground], FOREGROUND),
            background: rgb_of(set[NamedColor::Background], BACKGROUND),
            set,
        }
    }

    fn color(&self, color: Color, flags: Flags) -> Hsla {
        match color {
            Color::Spec(rgb) => to_hsla(rgb),
            Color::Named(NamedColor::Foreground | NamedColor::BrightForeground) => self.foreground,
            Color::Named(NamedColor::DimForeground) => self.foreground.opacity(0.7),
            Color::Named(NamedColor::Background) => self.background,
            Color::Named(NamedColor::Cursor) => self.foreground,
            Color::Named(named) => {
                let mut index = named as usize;
                if index >= NamedColor::DimBlack as usize {
                    index -= NamedColor::DimBlack as usize;
                }
                // Bold text in one of the first eight colours uses its bright twin.
                if flags.contains(Flags::BOLD) && index < 8 {
                    index += 8;
                }
                self.indexed(index)
            }
            Color::Indexed(i) => self.indexed(i as usize),
        }
    }

    fn indexed(&self, i: usize) -> Hsla {
        if let Some(rgb) = self.set[i] {
            return to_hsla(rgb);
        }
        if i < 16 {
            return rgb(ANSI[i]).into();
        }
        if i < 232 {
            let i = i - 16;
            let level = |v: usize| if v == 0 { 0 } else { 55 + v as u32 * 40 };
            let (r, g, b) = (level(i / 36), level(i / 6 % 6), level(i % 6));
            return rgb((r << 16) | (g << 8) | b).into();
        }
        let v = 8 + (i as u32 - 232) * 10;
        rgb((v << 16) | (v << 8) | v).into()
    }
}

fn to_hsla(c: Rgb) -> Hsla {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

/// The 16 ANSI colours: iTerm2's default palette, so programs look as they
/// do there.
const ANSI: [u32; 16] = [
    0x14191e, 0xb43c2a, 0x00c200, 0xc7c400, 0x2744c7, 0xc040be, 0x00c5c7, 0xc7c7c7, //
    0x686868, 0xdd7975, 0x58e790, 0xece100, 0xa7abf2, 0xe17ee1, 0x60fdff, 0xffffff,
];

/// The bytes a terminal sends for a keystroke, or `None` to leave it to the
/// window (⌘ shortcuts, bare modifiers).
fn key_bytes(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    if m.platform || m.function && keystroke.key == "fn" {
        return None;
    }
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    // xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    let param = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let cursor = |c: char| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[1;{param}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde =
        |n: u8| -> Vec<u8> { if param > 1 { format!("\x1b[{n};{param}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() } };
    let bytes = match keystroke.key.as_str() {
        "enter" => {
            if m.shift || m.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        "backspace" => {
            if m.alt {
                b"\x1b\x7f".to_vec()
            } else if m.control {
                b"\x08".to_vec()
            } else {
                b"\x7f".to_vec()
            }
        }
        "escape" => b"\x1b".to_vec(),
        "tab" => {
            if m.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" => tilde(3),
        "insert" => tilde(2),
        "f1" => b"\x1bOP".to_vec(),
        "f2" => b"\x1bOQ".to_vec(),
        "f3" => b"\x1bOR".to_vec(),
        "f4" => b"\x1bOS".to_vec(),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "space" if m.control => vec![0],
        key if m.control => {
            let c = key.chars().next()?;
            if key.chars().count() != 1 {
                return None;
            }
            let byte = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 - b'a' + 1,
                '@' | '2' => 0,
                '[' | '3' => 0x1b,
                '\\' | '4' => 0x1c,
                ']' | '5' => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '-' | '7' => 0x1f,
                '?' | '8' => 0x7f,
                _ => return None,
            };
            let mut out = if m.alt { vec![0x1b] } else { Vec::new() };
            out.push(byte);
            out
        }
        key => {
            // Option as Meta: Escape, then the key itself rather than the
            // character macOS composes (⌥B would be ∫).
            if m.alt {
                let base = if key == "space" { " " } else { key };
                if base.chars().count() != 1 {
                    return None;
                }
                let base = if m.shift { base.to_uppercase() } else { base.to_string() };
                let mut out = vec![0x1b];
                out.extend(base.as_bytes());
                return Some(out);
            }
            let text = keystroke.key_char.clone().or_else(|| (key == "space").then(|| " ".to_string()))?;
            text.into_bytes()
        }
    };
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program's OSC 7501 report reaches the view through the tap, and the
    /// parser still gets every byte: the text after it is on the screen.
    #[cfg(unix)]
    #[::core::prelude::v1::test]
    fn the_tap_finds_status_reports_and_the_parser_sees_all_output() {
        let (tx, mut rx) = unbounded();
        let listener = Listener(tx);
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &TermSize::new(40, 5), listener.clone())));
        let script = r"printf 'before\033]7501;state=blocked:kind=question\033\\after'; sleep 1";
        let options = tty::Options {
            shell: Some(tty::Shell::new("/bin/sh".into(), vec!["-c".into(), script.into()])),
            working_directory: None,
            drain_on_exit: true,
            env: Default::default(),
        };
        let pty = tty::new(&options, window_size((40, 5), START_CELL), 0).unwrap();
        let pty = TappedPty::new(AnyPty::Started(pty), listener.clone()).unwrap();
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false).unwrap();
        let sender = event_loop.channel();
        event_loop.spawn();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut report = None;
        while report.is_none() && std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(ShellEvent::Status(Signal::Report(r))) => report = Some(r),
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        let report = report.expect("no status report");
        assert_eq!((report.state, report.kind), (Some(program_status::State::Blocked), Some(program_status::Kind::Question)));

        let mut screen = String::new();
        while std::time::Instant::now() < deadline {
            let term = term.lock();
            screen = (0..10).map(|c| term.grid()[alacritty_terminal::index::Line(0)][Column(c)].c).collect();
            if screen == "beforeafte" {
                break;
            }
            drop(term);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(screen, "beforeafte");
        let _ = sender.send(Msg::Shutdown);
    }

    /// A shell started by `tty::new` and then let go of, as a restart lets
    /// go of it, is taken over by `Shell::adopt`: what is typed reaches it,
    /// what it writes is drawn, and its exit is noticed.
    #[cfg(unix)]
    #[::core::prelude::v1::test]
    fn adopted_shell_keeps_working() {
        use std::os::fd::AsRawFd as _;
        let script = r#"IFS= read -r line; printf 'got:%s' "$line"; sleep 0.3"#;
        let options = tty::Options {
            shell: Some(tty::Shell::new("/bin/sh".into(), vec!["-c".into(), script.into()])),
            working_directory: None,
            drain_on_exit: false,
            env: Default::default(),
        };
        let pty = tty::new(&options, window_size((40, 5), START_CELL), 0).unwrap();
        // SAFETY: duplicating a descriptor the pty owns.
        let fd = unsafe { libc::dup(pty.file().as_raw_fd()) };
        let pid = pty.child().id() as i32;
        // What `exec` does to the old program: nothing of `tty::Pty` runs again,
        // so its drop doesn't hang up the shell.
        std::mem::forget(pty);

        let mut shell = Shell::adopt(fd, pid, (40, 5)).unwrap();
        let mut events = shell.events.take().unwrap();
        shell.write(b"hello\r".as_slice());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut screen = String::new();
        while std::time::Instant::now() < deadline {
            let term = shell.term.lock();
            screen =
                (0..30).map(|c| term.grid()[alacritty_terminal::index::Line(1)][Column(c)].c).collect::<String>().trim_end().to_string();
            drop(term);
            if screen.contains("got:hello") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(screen.contains("got:hello"), "screen: {screen:?}");
        let mut exited = false;
        while !exited && std::time::Instant::now() < deadline {
            match events.try_recv() {
                Ok(ShellEvent::Term(Event::ChildExit(_))) => exited = true,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(exited, "the shell's exit wasn't noticed");
    }

    fn bytes(key: &'static str) -> Option<Vec<u8>> {
        let mut k = Keystroke::parse(key).unwrap();
        if k.key_char.is_none() && k.key.chars().count() == 1 && !k.modifiers.control && !k.modifiers.platform {
            k.key_char = Some(k.key.clone());
        }
        key_bytes(&k, TermMode::empty())
    }

    #[::core::prelude::v1::test]
    fn keys_map_to_terminal_bytes() {
        assert_eq!(bytes("a"), Some(b"a".to_vec()));
        assert_eq!(bytes("enter"), Some(b"\r".to_vec()));
        assert_eq!(bytes("ctrl-c"), Some(vec![3]));
        assert_eq!(bytes("up"), Some(b"\x1b[A".to_vec()));
        assert_eq!(bytes("shift-up"), Some(b"\x1b[1;2A".to_vec()));
        assert_eq!(bytes("alt-b"), Some(b"\x1bb".to_vec()));
        assert_eq!(bytes("cmd-c"), None);
        assert_eq!(key_bytes(&Keystroke::parse("up").unwrap(), TermMode::APP_CURSOR), Some(b"\x1bOA".to_vec()));
    }

    #[::core::prelude::v1::test]
    fn partial_scrolls_add_up() {
        let line = px(20.);
        let mut pending = px(0.);
        // A trackpad's small moves: nothing until a whole line has gone by.
        assert_eq!(whole_lines(&mut pending, px(6.), line), 0);
        assert_eq!(whole_lines(&mut pending, px(6.), line), 0);
        assert_eq!(whole_lines(&mut pending, px(6.), line), 0);
        assert_eq!(whole_lines(&mut pending, px(6.), line), 1);
        assert_eq!(pending, px(4.));
        assert_eq!(whole_lines(&mut pending, px(45.), line), 2);
        // Turning back drops what was left over.
        assert_eq!(whole_lines(&mut pending, px(-19.), line), 0);
        assert_eq!(whole_lines(&mut pending, px(-2.), line), -1);
        assert_eq!(whole_lines(&mut pending, px(-60.), line), -3);
    }

    #[::core::prelude::v1::test]
    fn thumb_follows_the_view() {
        // No scrollback: the thumb fills the track.
        assert_eq!(thumb(px(400.), 40, 0, 0), (px(0.), px(400.)));
        // 40 lines shown of 200: a fifth of the track, at the bottom.
        assert_eq!(thumb(px(400.), 40, 160, 0), (px(320.), px(80.)));
        // Scrolled all the way back: at the top. Halfway: in the middle.
        assert_eq!(thumb(px(400.), 40, 160, 160), (px(0.), px(80.)));
        assert_eq!(thumb(px(400.), 40, 160, 80), (px(160.), px(80.)));
        // Long scrollback keeps a thumb that can be grabbed.
        assert_eq!(thumb(px(400.), 40, 10_000, 0).1, THUMB_MIN);
        // Dragging the thumb back gives the offset that put it there.
        for offset in [0, 1, 80, 159, 160] {
            let (top, _) = thumb(px(400.), 40, 160, offset);
            assert_eq!(offset_for_thumb(top, px(400.), 40, 160), offset);
        }
        assert_eq!(offset_for_thumb(px(-50.), px(400.), 40, 160), 160);
        assert_eq!(offset_for_thumb(px(900.), px(400.), 40, 160), 0);
        assert_eq!(offset_for_thumb(px(10.), px(400.), 40, 0), 0);
    }

    #[::core::prelude::v1::test]
    fn mouse_reports_in_each_encoding() {
        let none = Modifiers::default();
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(mouse_report(Report::Press(MouseButton::Left), (0, 0), &none, sgr), Some(b"\x1b[<0;1;1M".to_vec()));
        assert_eq!(mouse_report(Report::Release(MouseButton::Right), (4, 9), &none, sgr), Some(b"\x1b[<2;5;10m".to_vec()));
        assert_eq!(mouse_report(Report::WheelUp, (2, 3), &none, sgr), Some(b"\x1b[<64;3;4M".to_vec()));
        assert_eq!(mouse_report(Report::WheelDown, (2, 3), &none, sgr), Some(b"\x1b[<65;3;4M".to_vec()));
        assert_eq!(mouse_report(Report::Move(Some(MouseButton::Left)), (0, 0), &none, sgr), Some(b"\x1b[<32;1;1M".to_vec()));
        assert_eq!(mouse_report(Report::Move(None), (0, 0), &none, sgr), Some(b"\x1b[<35;1;1M".to_vec()));
        let ctrl = Modifiers { control: true, ..Default::default() };
        assert_eq!(mouse_report(Report::Press(MouseButton::Left), (0, 0), &ctrl, sgr), Some(b"\x1b[<16;1;1M".to_vec()));
        // X10: 32 + button, then 32 + column and line from 1; a release doesn't say which button.
        let x10 = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(mouse_report(Report::Press(MouseButton::Left), (0, 0), &none, x10), Some(b"\x1b[M !!".to_vec()));
        assert_eq!(mouse_report(Report::Release(MouseButton::Left), (1, 2), &none, x10), Some(b"\x1b[M#\"#".to_vec()));
        assert_eq!(mouse_report(Report::WheelUp, (300, 0), &none, x10), None);
        let utf8 = x10 | TermMode::UTF8_MOUSE;
        assert_eq!(mouse_report(Report::WheelUp, (300, 0), &none, utf8), Some("\x1b[M`\u{14d}!".as_bytes().to_vec()));
    }
}
