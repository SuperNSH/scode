//! The keymap's own state: cursor, selection, view, registers, options and the actions it
//! asks the app to perform.
//!
//! Ported from nsvim `crates/editor-core/src/editor.rs` and `vim/mod.rs` (MIT).

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::key::KeyInput;

/// A position in a document: zero-based line and char column (not counting the line end).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Pos {
    /// Line, 0-based.
    pub line: usize,
    /// Char column, 0-based.
    pub col: usize,
}

impl Pos {
    /// A position.
    pub const fn new(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }
}

/// The kind of a Visual selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VisualKind {
    /// Character-wise.
    #[default]
    Char,
    /// Line-wise.
    Line,
    /// A rectangle.
    Block,
}

/// The current Visual selection: its kind, where it started and where the cursor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visual {
    /// Kind of selection.
    pub kind: VisualKind,
    /// The end that stays put.
    pub start: Pos,
    /// The end the cursor is on.
    pub end: Pos,
}

/// The mode the keymap is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VimMode {
    /// Normal mode.
    #[default]
    Normal,
    /// A command is half typed (`"a2d`, `g`, `z`): Normal mode waiting for the rest of a
    /// motion or an operator's target.
    OperatorPending,
    /// Insert mode.
    Insert,
    /// Replace mode (`R`).
    Replace,
    /// Visual mode, of some kind.
    Visual(VisualKind),
    /// Typing on the command line: `:`, `/` or `?`.
    Command,
}

impl VimMode {
    /// The label a status line shows.
    pub fn label(self) -> &'static str {
        match self {
            VimMode::Normal => "NORMAL",
            VimMode::OperatorPending => "OPERATOR",
            VimMode::Insert => "INSERT",
            VimMode::Replace => "REPLACE",
            VimMode::Visual(VisualKind::Char) => "VISUAL",
            VimMode::Visual(VisualKind::Line) => "V-LINE",
            VimMode::Visual(VisualKind::Block) => "V-BLOCK",
            VimMode::Command => "COMMAND",
        }
    }
}

/// What the keymap asks the app to do outside the text. Everything here is the app's: the
/// keymap only asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VimAction {
    /// Write the document (`:w`), optionally to a new path (`:w path`); `force` is `:w!`.
    Save {
        /// The path to write to, or the document's own.
        path: Option<String>,
        /// `:w!`: overwrite a read-only file or one that changed on disk.
        force: bool,
    },
    /// Write every modified document (`:wa`).
    SaveAll,
    /// Close the document (`:q`, `:q!`).
    Quit {
        /// Skip the unsaved-changes check.
        force: bool,
    },
    /// Close every document and quit (`:qa`, `:qa!`).
    QuitAll {
        /// Skip the unsaved-changes check.
        force: bool,
    },
    /// Open a file (`:e path`). Relative to the project.
    Open(String),
    /// Open a file with the cursor at a position.
    OpenAt(String, Pos),
    /// Reload the document from disk (`:e!`).
    Reload,
    /// Undo one step (`u`). The Editor owns undo.
    Undo,
    /// Redo one step (`Ctrl-r`). The Editor owns redo.
    Redo,
    /// Run a shell command and show its output (`:!cargo fmt`).
    Shell(String),
    /// Replace lines `first..=last` (0-based, inclusive) with the output of `cmd` run on them.
    Filter {
        /// First line, 0-based.
        first: usize,
        /// Last line, 0-based, inclusive.
        last: usize,
        /// The shell command.
        cmd: String,
    },
    /// Read the system clipboard register (`"+`, `"*`) and paste or type it; the app answers
    /// with [`VimKeymap::paste_text`] or [`VimKeymap::insert_text`].
    ClipboardRead {
        /// `+`, `*` or `"`.
        register: char,
    },
    /// Put `text` on the system clipboard register.
    ClipboardWrite {
        /// `+`, `*` or `"`.
        register: char,
        /// The text.
        text: String,
    },
    /// Set an option from `:set name=value` (`numbers`, `wrap`, ...): one for every option,
    /// including the ones the keymap applied itself.
    SetOption {
        /// Canonical option name.
        name: String,
        /// The value (`"true"`, `"4"`, `"?"` to ask, `"!"` to flip).
        value: String,
    },
    /// Show a line on the command line. Errors (Vim's `E…` messages) come through here too.
    Message(String),
    /// The mode changed.
    ModeChanged(VimMode),
    /// Search lines `first..=last` for `pattern` and highlight the matches (`Search{
    /// pattern, direction }`); `direction` is `true` for `?`.
    Search {
        /// The Vim-magic pattern.
        pattern: String,
        /// Backward (`?`).
        backward: bool,
    },
    /// An Ex command or app key the keymap does not handle itself, verbatim: `Rename`,
    /// `Format`, `Grep`, `enew`, `bd`, `ls`, `bn`, `vsplit`, or a Normal-mode chord in key
    /// notation (`gd`, `K`, `<C-w>l`).
    Ex {
        /// The command line without its `:`, or the key notation.
        cmd: String,
    },
    /// No syntax tree is available for `]f` / `[f`: the app may show its symbol picker
    /// ([`VimKeymap::symbols`] lists them when a tree is given).
    Symbols,
    /// `gf`: open the file named at `Pos` (the start of the name); the app resolves it.
    GotoFile(Pos),
}

/// A register's contents. `linewise` text pastes as whole lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reg {
    /// The text.
    pub text: String,
    /// Whole lines, each ending in `\n`.
    pub linewise: bool,
}

/// The registers: unnamed, `a`-`z`, the last yank `0`, the numbered deletes `1`-`9`, the
/// small delete `-` and the last insert `.`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registers {
    /// The unnamed register, `"`.
    pub unnamed: Reg,
    /// `a`-`z`.
    pub named: HashMap<char, Reg>,
    /// The last yank, `0`.
    pub yank: Reg,
    /// Deletes and changes of a line or more, newest first: `1` to `9`.
    pub numbered: VecDeque<Reg>,
    /// The last delete inside one line, `-`.
    pub small: Reg,
    /// The text typed in the last Insert session, `.`.
    pub inserted: Reg,
}

impl Registers {
    /// Register `name`: `None` and `"` are the unnamed one; `+` and `*` read it too (the
    /// app mirrors the system clipboard into it).
    pub fn get(&self, name: Option<char>) -> Option<&Reg> {
        match name {
            None | Some('"') | Some('+') | Some('*') => Some(&self.unnamed),
            Some('0') => Some(&self.yank),
            Some(c @ '1'..='9') => self.numbered.get(c as usize - '1' as usize),
            Some('-') => Some(&self.small),
            Some('.') => Some(&self.inserted),
            Some(c) => self.named.get(&c.to_ascii_lowercase()),
        }
    }

    /// Stores a yank or delete. An uppercase name appends, as in Vim.
    pub fn set(&mut self, name: Option<char>, reg: Reg, yank: bool) {
        if let Some(c) = name.filter(|c| c.is_ascii_alphabetic()) {
            let slot = self.named.entry(c.to_ascii_lowercase()).or_default();
            if c.is_ascii_uppercase() {
                slot.text.push_str(&reg.text);
                slot.linewise |= reg.linewise;
            } else {
                *slot = reg.clone();
            }
        }
        if let Some(c @ '1'..='9') = name {
            let i = c as usize - '1' as usize;
            while self.numbered.len() <= i {
                self.numbered.push_back(Reg::default());
            }
            self.numbered[i] = reg.clone();
        } else if name == Some('-') {
            self.small = reg.clone();
        }
        if yank {
            self.yank = reg.clone();
        } else if name.is_none() || name == Some('"') {
            if reg.linewise || reg.text.contains('\n') {
                self.numbered.push_front(reg.clone());
                self.numbered.truncate(9);
            } else {
                self.small = reg.clone();
            }
        }
        self.unnamed = reg;
    }
}

/// Editing options, from configuration and `:set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Options {
    /// `tabstop` / `shiftwidth`: the width of one indent level.
    pub tab_width: usize,
    /// `expandtab`: indent with spaces.
    pub spaces: bool,
    /// `scrolloff`: lines kept around the cursor when it scrolls into view.
    pub scrolloff: usize,
    /// `ignorecase`: search ignores case, unless `smartcase` sees an uppercase letter.
    pub ignorecase: bool,
    /// `smartcase`.
    pub smartcase: bool,
    /// `magic`: the regex syntax is Vim's magic one.
    pub magic: bool,
    /// `gdefault`: `:s` replaces every match on a line unless `/g` is given.
    pub gdefault: bool,
    /// `whichwrap`: the keys `h l < > [ ]` that may cross a line end.
    pub whichwrap: String,
    /// `hlsearch`: highlight the last search until `:noh`.
    pub hlsearch: bool,
    /// Close brackets and quotes while typing.
    pub autoclose: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            tab_width: 4,
            spaces: true,
            scrolloff: 8,
            ignorecase: true,
            smartcase: true,
            magic: true,
            gdefault: false,
            whichwrap: "b,s".into(),
            hlsearch: true,
            autoclose: true,
        }
    }
}

/// The command line while it is typed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmdLine {
    /// `:`, `/` or `?`.
    pub kind: char,
    /// The text typed.
    pub text: String,
    /// The caret, in chars.
    pub caret: usize,
}

/// The last search.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    /// The Vim-magic pattern.
    pub pattern: String,
    /// `?` searches backward.
    pub backward: bool,
}

/// A named place in a file, as Go to Symbol lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VimSymbol {
    /// Its name.
    pub name: String,
    /// What it is: `Function`, `Method`, `Struct`, ...
    pub kind: String,
    /// Where its name starts.
    pub pos: Pos,
    /// How many symbols it sits in: 0 at the top level, 1 for a method in a class.
    pub depth: usize,
}

/// The most times a count repeats a command that edits (a macro, an undo, a search step, an
/// insert session): a line motion's count is a line number and stays unbounded.
pub(crate) const MAX_REPEAT: usize = 10_000;
/// The most one put repeats a register, in bytes.
pub(crate) const MAX_PUT_BYTES: usize = 16 * 1024 * 1024;
/// The most indent levels one `>` or `<` adds or removes.
pub(crate) const MAX_SHIFT: usize = 100;

/// `text` repeated `count` times, at most [`MAX_PUT_BYTES`].
pub(crate) fn repeat_capped(text: &str, count: usize) -> String {
    let max = if text.is_empty() {
        count.max(1)
    } else {
        (MAX_PUT_BYTES / text.len()).max(1)
    };
    text.repeat(count.max(1).min(max))
}

/// A change buffered until the command ends: replace `[start, end)` with `inserted`, in the
/// coordinates of the text as it was when the command began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// The pending command, the count, dot repeat, macros, marks, histories: the engine.
#[derive(Clone, Debug)]
pub(crate) struct Engine {
    pub mode: Mode,
    pub pending: Vec<KeyInput>,
    pub last_find: Option<(char, bool, bool)>,
    pub dot: Option<crate::normal::Dot>,
    pub insert: Option<crate::insert::InsertSession>,
    pub replaying: u32,
    pub recording: Option<char>,
    pub rec_keys: Vec<KeyInput>,
    pub macros: HashMap<char, Vec<KeyInput>>,
    pub last_macro: Option<char>,
    pub marks: std::collections::BTreeMap<char, usize>,
    pub jumps: Vec<Pos>,
    pub jump_idx: usize,
    pub last_visual: Option<(Pos, Pos, VisualKind)>,
    pub one_shot: bool,
    pub cmd_from: Option<Mode>,
    pub ex_history: Vec<String>,
    pub search_history: Vec<String>,
    pub hist_idx: Option<usize>,
    pub hist_prefix: String,
    pub last_ex: Option<String>,
    pub put_target: Option<crate::visual::PutTarget>,
    pub block: Option<crate::visual::BlockInsert>,
    pub last_sub: Option<(String, String, String)>,
    pub replace: Option<Vec<crate::replace::Covered>>,
    pub confirm: Option<crate::confirm::Confirm>,
    pub op_search: Option<crate::normal::Cmd>,
    pub uline: Option<String>,
    pub keep_view: bool,
    pub pending_text: String,
    /// A `"+p` or `"*p` waiting for the clipboard: before the cursor, how many times.
    pub clip_paste: Option<(bool, usize)>,
}

impl Default for Engine {
    fn default() -> Engine {
        Engine {
            mode: Mode::Normal,
            pending: Vec::new(),
            last_find: None,
            dot: None,
            insert: None,
            replaying: 0,
            recording: None,
            rec_keys: Vec::new(),
            macros: HashMap::new(),
            last_macro: None,
            marks: std::collections::BTreeMap::new(),
            jumps: Vec::new(),
            jump_idx: 0,
            last_visual: None,
            one_shot: false,
            cmd_from: None,
            ex_history: Vec::new(),
            search_history: Vec::new(),
            hist_idx: None,
            hist_prefix: String::new(),
            last_ex: None,
            put_target: None,
            block: None,
            last_sub: None,
            replace: None,
            confirm: None,
            op_search: None,
            uline: None,
            keep_view: false,
            pending_text: String::new(),
            clip_paste: None,
        }
    }
}

/// The mode the engine works in; the public one is [`VimMode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Normal,
    Insert,
    Visual(VisualKind),
    Command,
}

/// A line on the command line after a command ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Msg {
    pub text: String,
    pub error: bool,
}

/// A Vim keymap bound to no document: one per editor document, created with
/// [`VimKeymap::new`], opt-in, and idle (no thread, timer, I/O or static) until a key arrives.
#[derive(Clone, Debug)]
pub struct VimKeymap {
    /// The cursor: where it is and the column `j` and `k` try to keep.
    pub cursor: Pos,
    /// The other end of a Visual selection.
    pub anchor: Option<Pos>,
    /// The column `j` and `k` try to keep (Vim's curswant). `usize::MAX` sticks to line ends.
    pub want_col: usize,
    /// The first line on screen.
    pub top: usize,
    /// Text rows on screen, set by the app.
    pub rows: usize,
    /// The registers.
    pub regs: Registers,
    /// The command line while it is typed.
    pub cmd: Option<CmdLine>,
    /// The last search.
    pub search: Search,
    /// The options.
    pub opts: Options,
    /// The file name the document is saved under, for `:w`, comment tokens and the language
    /// of tree-sitter objects. The app sets it.
    pub path: Option<String>,
    pub(crate) msg: Option<Msg>,
    pub(crate) eng: Engine,
}

impl Default for VimKeymap {
    fn default() -> VimKeymap {
        VimKeymap::new()
    }
}

impl VimKeymap {
    /// A keymap in Normal mode with the default options.
    #[must_use]
    pub fn new() -> VimKeymap {
        VimKeymap {
            cursor: Pos::default(),
            anchor: None,
            want_col: 0,
            top: 0,
            rows: 30,
            regs: Registers::default(),
            cmd: None,
            search: Search::default(),
            opts: Options::default(),
            path: None,
            msg: None,
            eng: Engine::default(),
        }
    }

    /// The mode, as the status line shows it. Normal mode with a half-typed command reports
    /// [`VimMode::OperatorPending`].
    #[must_use]
    pub fn mode(&self) -> VimMode {
        match self.eng.mode {
            Mode::Normal if self.is_operator_pending() => VimMode::OperatorPending,
            Mode::Normal => VimMode::Normal,
            Mode::Insert if self.eng.replace.is_some() => VimMode::Replace,
            Mode::Insert => VimMode::Insert,
            Mode::Visual(k) => VimMode::Visual(k),
            Mode::Command => VimMode::Command,
        }
    }

    fn is_operator_pending(&self) -> bool {
        let mut i = 0;
        let pending = &self.eng.pending;
        if pending.first().and_then(|k| k.typed()) == Some('"') {
            i = 2;
        }
        while pending
            .get(i)
            .and_then(|k| k.typed())
            .is_some_and(|c| c.is_ascii_digit())
        {
            i += 1;
        }
        match pending.get(i).and_then(|k| k.typed()) {
            Some('d' | 'c' | 'y' | '>' | '<' | '=') => true,
            Some('g') => matches!(
                pending.get(i + 1).and_then(|k| k.typed()),
                Some('u' | 'U' | '~' | 'c')
            ),
            _ => false,
        }
    }

    /// The cursor.
    #[must_use]
    pub fn cursor(&self) -> Pos {
        self.cursor
    }

    /// The cursor, moved and clamped for the mode. The app calls it before it moves the
    /// cursor far (Go to Line, a symbol); [`VimKeymap::remember_jump`] keeps the way back.
    pub fn set_cursor(&mut self, doc: &dyn crate::doc::VimDoc, p: Pos) {
        let mut buf = crate::buf::Buf::new(doc);
        self.cursor = buf.clamp(p, self.eng.mode == Mode::Insert);
        self.want_col = self.cursor.col;
    }

    /// The Visual selection, if any.
    #[must_use]
    pub fn visual(&self) -> Option<Visual> {
        let kind = match self.eng.mode {
            Mode::Visual(k) => k,
            _ => VisualKind::Char,
        };
        self.anchor.map(|start| Visual {
            kind,
            start,
            end: self.cursor,
        })
    }

    /// The command line while it is typed.
    #[must_use]
    pub fn cmdline(&self) -> Option<&CmdLine> {
        self.cmd.as_ref()
    }

    /// The keys of the unfinished command, for the command line's showcmd area (`2d`, `"a`).
    #[must_use]
    pub fn pending(&self) -> &str {
        &self.eng.pending_text
    }

    /// The registers.
    #[must_use]
    pub fn registers(&self) -> &Registers {
        &self.regs
    }

    /// The last search.
    #[must_use]
    pub fn last_search(&self) -> &Search {
        &self.search
    }

    /// The last message (`Some` until the next command replaces it). Errors are Vim's `E…`
    /// texts.
    #[must_use]
    pub fn last_message(&self) -> Option<&str> {
        self.msg.as_ref().map(|m| m.text.as_str())
    }

    /// The options.
    #[must_use]
    pub fn options(&self) -> &Options {
        &self.opts
    }

    /// Replaces the options.
    pub fn set_options(&mut self, opts: Options) {
        self.opts = opts;
    }

    /// Register `name`'s contents, or `None` when it is empty or unset. `/` is the last
    /// search and `:` the last Ex command.
    #[must_use]
    pub fn register(&self, name: Option<char>) -> Option<Reg> {
        self.reg(name)
    }

    /// Forgets the last message, as a new command line does.
    pub fn clear_message(&mut self) {
        self.msg = None;
    }

    /// The options, to change one.
    pub fn options_mut(&mut self) -> &mut Options {
        &mut self.opts
    }

    /// The file name of the document, for `:w`, comment tokens and the language of
    /// tree-sitter objects.
    pub fn set_path(&mut self, path: Option<String>) {
        self.path = path;
    }

    /// The register a macro is being recorded into, for the status line (`recording @q`).
    #[must_use]
    pub fn recording(&self) -> Option<char> {
        self.eng.recording
    }

    /// The first line on screen.
    #[must_use]
    pub fn top_line(&self) -> usize {
        self.top
    }

    /// The bytes the keymap holds on the heap (registers, macros, histories, marks), for
    /// the idle budget: a fresh keymap and one that typed a hundred keys stay under 64 KiB.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        let eng = &self.eng;
        let key = std::mem::size_of::<KeyInput>();
        self.regs.unnamed.text.capacity()
            + self
                .regs
                .named
                .values()
                .map(|r| r.text.capacity() + std::mem::size_of::<Reg>() + 24)
                .sum::<usize>()
            + self.regs.yank.text.capacity()
            + self
                .regs
                .numbered
                .iter()
                .map(|r| r.text.capacity() + std::mem::size_of::<Reg>())
                .sum::<usize>()
            + self.regs.small.text.capacity()
            + self.regs.inserted.text.capacity()
            + self.path.as_ref().map_or(0, |p| p.capacity())
            + self.msg.as_ref().map_or(0, |m| m.text.capacity())
            + self.cmd.as_ref().map_or(0, |c| c.text.capacity())
            + self.search.pattern.capacity()
            + self.opts.whichwrap.capacity()
            + eng.pending.capacity() * key
            + eng.rec_keys.capacity() * key
            + eng
                .macros
                .values()
                .map(|k| k.capacity() * key)
                .sum::<usize>()
            + eng.marks.len()
                * (std::mem::size_of::<char>() + std::mem::size_of::<usize>() * 2 + 16)
            + eng.jumps.capacity() * std::mem::size_of::<Pos>()
            + eng.ex_history.iter().map(|s| s.capacity()).sum::<usize>()
            + eng.ex_history.capacity() * std::mem::size_of::<String>()
            + eng
                .search_history
                .iter()
                .map(|s| s.capacity())
                .sum::<usize>()
            + eng.search_history.capacity() * std::mem::size_of::<String>()
            + eng.hist_prefix.capacity()
            + eng.last_ex.as_ref().map_or(0, |s| s.capacity())
            + eng
                .last_sub
                .as_ref()
                .map_or(0, |(a, b, c)| a.capacity() + b.capacity() + c.capacity())
            + eng.uline.as_ref().map_or(0, |s| s.capacity())
            + eng.insert.as_ref().map_or(0, |s| s.keys.capacity() * key)
            + eng.replace.as_ref().map_or(0, |r| r.capacity() * 4)
            + eng.confirm.as_ref().map_or(0, |_| 128)
            + eng.pending_text.capacity()
    }

    /// Scrolls so the cursor is on screen with `scrolloff` lines around it. The app calls
    /// it after it scrolled the view or resized the window.
    pub fn scroll_to_cursor(&mut self, doc: &dyn crate::doc::VimDoc) {
        let mut buf = crate::buf::Buf::new(doc);
        crate::engine::scroll_to_cursor(self, &mut buf);
    }

    /// Sets the text rows on screen.
    pub fn set_rows(&mut self, rows: usize) {
        self.rows = rows.max(1);
    }
}

pub(crate) fn pending_str(pending: &[KeyInput]) -> String {
    let mut s = String::new();
    for k in pending {
        s.push_str(&k.show());
    }
    s
}
