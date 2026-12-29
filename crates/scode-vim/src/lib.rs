#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The Vim keymap (C1, opt-in, default off): Normal, Insert, Replace, Visual and
//! Command-line modes over any [`doc::VimDoc`], with registers, marks, macros, the jump
//! list, a Vim-magic regex for `/` and `:s`, and tree-sitter text objects over an existing
//! `scode_syntax::Document`.
//!
//! Ported from nsvim `crates/editor-core` (MIT). Nothing here starts a thread, a timer or
//! I/O, and nothing is static: a [`VimKeymap`] costs its own bytes until a key arrives, and
//! the workspace links none of it unless a crate depends on `scode-vim`. Everything outside
//! the text comes back as a [`VimAction`] for the app; the Editor owns undo (one
//! [`doc::VimDoc::edit`] call is one undo unit). The contract for text the keymap did not
//! write: the bridge calls [`VimKeymap::document_changed`] after it applies an
//! `Undo`/`Redo` action and for every external `EditBatch` (ADR-0013 `subscribe`), so the
//! cursor and the selection stay on the text.
//!
//! Layout: [`key`] (keys), [`doc`] (the document trait and the `ShadowDoc` binding),
//! [`state`] (the keymap, modes, actions, registers, options), [`regex`], [`langs`]
//! (per-language node kinds), [`operator::comment_token`].

use serde::{Deserialize, Serialize};

pub mod doc;
pub mod key;
pub mod langs;
pub mod regex;
pub mod state;

mod buf;
mod cmdline;
mod cmds;
mod confirm;
mod engine;
mod ex;
mod global;
mod insert;
mod motion;
mod normal;
mod objects;
mod operator;
mod options;
mod replace;
mod search;
mod sentence;
mod system;
mod tags;
mod textobj;
mod visual;

pub use doc::VimDoc;
pub use key::{KeyCode, KeyInput};
pub use operator::comment_token;
pub use state::{
    CmdLine, Options, Pos, Reg, Registers, Search, VimAction, VimKeymap, VimMode, VimSymbol,
    Visual, VisualKind,
};

/// A kind of code structure the tree-sitter text objects and motions target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SyntaxObj {
    /// `af` `if` `]f` `[f`: functions, methods and closures.
    Function,
    /// `ac` `ic` `]c` `[c`: classes, structs, enums, traits, interfaces and impl blocks.
    Class,
    /// `aa` `ia` `]a` `[a`: a parameter or argument in a list.
    Parameter,
    /// `a/` `i/`: a comment, or a run of line comments.
    Comment,
}

impl From<SyntaxObj> for objects::Obj {
    fn from(o: SyntaxObj) -> objects::Obj {
        match o {
            SyntaxObj::Function => objects::Obj::Function,
            SyntaxObj::Class => objects::Obj::Class,
            SyntaxObj::Parameter => objects::Obj::Parameter,
            SyntaxObj::Comment => objects::Obj::Comment,
        }
    }
}

/// The `obj` around `pos` as a byte range `[a, b)`, and whether it covers whole lines (then
/// `a` starts the first line and `b` ends the last). `inner` is the body without signature
/// and braces; `count` 2 picks the enclosing one. `None` without a node around `pos`.
#[allow(clippy::too_many_arguments)]
pub fn object_range(
    syntax: &scode_syntax::Document,
    doc: &dyn VimDoc,
    path: Option<&str>,
    pos: Pos,
    obj: SyntaxObj,
    inner: bool,
    count: usize,
) -> Option<(usize, usize, bool)> {
    let mut buf = buf::Buf::new(doc);
    objects::object(syntax, path, &mut buf, pos, obj.into(), inner, count)
}

/// Where the `count`th next (or previous) `obj` starts, or ends when `end` is true.
#[allow(clippy::too_many_arguments)]
pub fn object_jump(
    syntax: &scode_syntax::Document,
    doc: &dyn VimDoc,
    path: Option<&str>,
    pos: Pos,
    obj: SyntaxObj,
    forward: bool,
    end: bool,
    count: usize,
) -> Option<Pos> {
    let mut buf = buf::Buf::new(doc);
    objects::jump(syntax, path, &mut buf, pos, obj.into(), forward, end, count)
}

/// Runs an Ex command line (without its `:`) against the keymap and the document, as `:` and
/// `@:` do; returns what the app must do.
pub fn run_ex(vm: &mut VimKeymap, doc: &mut dyn VimDoc, line: &str) -> Vec<VimAction> {
    let msg_before = vm.msg.clone();
    let mut ctx = buf::Ctx::new(doc, None);
    ex::run_ex(vm, &mut ctx, line);
    ctx.settle(vm);
    if vm.msg != msg_before
        && let Some(text) = vm.msg.as_ref().map(|m| m.text.clone())
    {
        ctx.out.push(VimAction::Message(text));
    }
    std::mem::take(&mut ctx.out)
}
