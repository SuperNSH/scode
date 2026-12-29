//! `:set`: the options the keymap owns, and the ones it hands to the app.
//!
//! Ported from nsvim `crates/editor-core/src/vim/options.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::Ctx;
use crate::state::{VimAction, VimKeymap};

type Res = Result<(), String>;

/// `:set`: applies the options the keymap owns, and hands every option to the app. For an
/// option the app owns, `name?` and `name!` reach it as the values `?` and `!`.
pub(crate) fn set(vm: &mut VimKeymap, ctx: &mut Ctx, args: &str) -> Res {
    for arg in args.split_whitespace() {
        if let Some(name) = arg.strip_suffix('?') {
            match core_value(vm, canonical(name)) {
                Some(v) => vm.message(format!("  {name}={v}")),
                None => ctx.push(VimAction::SetOption {
                    name: canonical(name).to_string(),
                    value: "?".into(),
                }),
            }
            continue;
        }
        let (name, value) = if let Some((k, v)) = arg.split_once('=') {
            (k, v.to_string())
        } else if let Some(k) = arg.strip_suffix('!') {
            match core_value(vm, canonical(k)) {
                Some(v) if v == "true" || v == "false" => (k, (v == "false").to_string()),
                Some(_) => return Err(format!("E488: Trailing characters: {arg}")),
                None => (k, "!".to_string()),
            }
        } else if let Some(k) = arg.strip_prefix("no").filter(|k| is_bool(k)) {
            (k, "false".to_string())
        } else {
            (arg, "true".to_string())
        };
        let name = canonical(name);
        let number = |v: &str| {
            v.parse::<usize>()
                .map_err(|_| format!("E521: Number required after =: {arg}"))
        };
        let boolean = |v: &str| v == "true";
        match name {
            "tabstop" | "shiftwidth" | "softtabstop" => {
                vm.opts.tab_width = number(&value)?.clamp(1, 16)
            }
            "expandtab" => vm.opts.spaces = boolean(&value),
            "scrolloff" => vm.opts.scrolloff = number(&value)?,
            "hlsearch" => vm.opts.hlsearch = boolean(&value),
            "ignorecase" => vm.opts.ignorecase = boolean(&value),
            "smartcase" => vm.opts.smartcase = boolean(&value),
            "magic" => vm.opts.magic = boolean(&value),
            "gdefault" => vm.opts.gdefault = boolean(&value),
            "whichwrap" => vm.opts.whichwrap = value.clone(),
            _ => {}
        }
        ctx.push(VimAction::SetOption {
            name: name.to_string(),
            value,
        });
    }
    Ok(())
}

/// The value of an option the keymap owns, for `name?` and `name!`.
fn core_value(vm: &VimKeymap, name: &str) -> Option<String> {
    Some(match name {
        "tabstop" | "shiftwidth" | "softtabstop" => vm.opts.tab_width.to_string(),
        "expandtab" => vm.opts.spaces.to_string(),
        "scrolloff" => vm.opts.scrolloff.to_string(),
        "hlsearch" => vm.opts.hlsearch.to_string(),
        "ignorecase" => vm.opts.ignorecase.to_string(),
        "smartcase" => vm.opts.smartcase.to_string(),
        "magic" => vm.opts.magic.to_string(),
        "gdefault" => vm.opts.gdefault.to_string(),
        "whichwrap" => vm.opts.whichwrap.clone(),
        _ => return None,
    })
}

fn is_bool(name: &str) -> bool {
    matches!(
        canonical(name),
        "expandtab"
            | "wrap"
            | "number"
            | "relativenumber"
            | "cursorline"
            | "list"
            | "hlsearch"
            | "ignorecase"
            | "smartcase"
            | "magic"
            | "gdefault"
            | "mouse"
            | "ligatures"
    )
}

fn canonical(name: &str) -> &str {
    match name {
        "ts" => "tabstop",
        "sw" => "shiftwidth",
        "sts" => "softtabstop",
        "et" => "expandtab",
        "so" => "scrolloff",
        "nu" => "number",
        "rnu" => "relativenumber",
        "cul" => "cursorline",
        "hls" => "hlsearch",
        "ic" => "ignorecase",
        "scs" => "smartcase",
        "gd" => "gdefault",
        "ww" => "whichwrap",
        n => n,
    }
}
