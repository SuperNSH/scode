#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Builtin language packs: statically linked grammars
//! (tree-sitter-rust 0.24.2, tree-sitter-json 0.24.8 per ADR-0011),
//! queries and `pack.toml` metadata (docs/prd/050-syntax-intel.md
//! section 3), embedded with `include_str!` and compiled once at
//! registration via `scode_syntax::Pack::compile`.
//!
//! Pack contents:
//! - rust: pack.toml + the shipped tree-sitter-rust highlights
//!   query verbatim, plus hand-written folds.scm (@fold captures)
//!   and brackets.scm (@open/@close captures).
//! - json: pack.toml + highlights adapted from the shipped
//!   tree-sitter-json query (keys as @property), folds.scm only
//!   for structure -- JSON has no brackets.scm, so bracket
//!   matching uses the scode-syntax scanner fallback.

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_syntax::{Pack, PackWarning, Registry, language_from_fn};

/// A prepared builtin pack: parsed `pack.toml` metadata, query
/// sources and the statically linked grammar, ready to compile.
/// This is `scode_syntax::PackSpec` under the brief's name --
/// there is exactly one representation of uncompiled pack inputs.
pub use scode_syntax::PackSpec as PreparedPack;

const RUST_PACK_TOML: &str = include_str!("../packs/rust/pack.toml");
const RUST_HIGHLIGHTS: &str = include_str!("../packs/rust/queries/highlights.scm");
const RUST_FOLDS: &str = include_str!("../packs/rust/queries/folds.scm");
const RUST_BRACKETS: &str = include_str!("../packs/rust/queries/brackets.scm");
const JSON_PACK_TOML: &str = include_str!("../packs/json/pack.toml");
const JSON_HIGHLIGHTS: &str = include_str!("../packs/json/queries/highlights.scm");
const JSON_FOLDS: &str = include_str!("../packs/json/queries/folds.scm");
const TYPESCRIPT_PACK_TOML: &str = include_str!("../packs/typescript/pack.toml");
const TYPESCRIPT_HIGHLIGHTS: &str = include_str!("../packs/typescript/queries/highlights.scm");
const TYPESCRIPT_FOLDS: &str = include_str!("../packs/typescript/queries/folds.scm");
const TYPESCRIPT_BRACKETS: &str = include_str!("../packs/typescript/queries/brackets.scm");
const PYTHON_PACK_TOML: &str = include_str!("../packs/python/pack.toml");
const PYTHON_HIGHLIGHTS: &str = include_str!("../packs/python/queries/highlights.scm");
const PYTHON_FOLDS: &str = include_str!("../packs/python/queries/folds.scm");
const PYTHON_BRACKETS: &str = include_str!("../packs/python/queries/brackets.scm");
const GO_PACK_TOML: &str = include_str!("../packs/go/pack.toml");
const GO_HIGHLIGHTS: &str = include_str!("../packs/go/queries/highlights.scm");
const GO_FOLDS: &str = include_str!("../packs/go/queries/folds.scm");
const GO_BRACKETS: &str = include_str!("../packs/go/queries/brackets.scm");
const MARKDOWN_PACK_TOML: &str = include_str!("../packs/markdown/pack.toml");
const MARKDOWN_HIGHLIGHTS: &str = include_str!("../packs/markdown/queries/highlights.scm");
const MARKDOWN_FOLDS: &str = include_str!("../packs/markdown/queries/folds.scm");

/// `E_PARSE` for malformed pack metadata (cold).
#[cold]
fn pack_toml_err(pack: &str, message: String) -> ScodeError {
    ScodeError::new(
        ErrorCode::Parse,
        format!("pack {pack:?} pack.toml: {message}"),
    )
}

/// Parsed `pack.toml` fields (docs/prd/050 section 3 format).
struct PackMeta {
    /// Pack id, validated against the directory.
    id: String,
    /// Extensions without dots.
    extensions: Vec<String>,
    /// Exact file names.
    filenames: Vec<String>,
    /// Line comment token, if declared.
    line_comment: Option<String>,
    /// Block comment delimiters, if declared.
    block_comment: Option<(String, String)>,
    /// LSP recipe id, if declared.
    lsp_recipe: Option<String>,
}

/// Optional string field of a toml table.
fn opt_str(table: &toml::Table, key: &str, pack: &str) -> ScodeResult<Option<String>> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(pack_toml_err(
            pack,
            format!("field {key:?} must be a string"),
        )),
    }
}

/// String-array field, defaulting to empty when absent.
fn str_array(table: &toml::Table, key: &str, pack: &str) -> ScodeResult<Vec<String>> {
    match table.get(key) {
        None => Ok(Vec::new()),
        Some(toml::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    toml::Value::String(value) => out.push(value.clone()),
                    _ => {
                        return Err(pack_toml_err(
                            pack,
                            format!("field {key:?} must be an array of strings"),
                        ));
                    }
                }
            }
            Ok(out)
        }
        Some(_) => Err(pack_toml_err(
            pack,
            format!("field {key:?} must be an array of strings"),
        )),
    }
}

/// Parses and validates one embedded pack.toml against the
/// expected id and grammar crate name. Unknown fields are
/// ignored (forward compatibility); a `version` other than 1 is
/// `E_UNSUPPORTED`.
fn parse_pack_toml(
    source: &str,
    expected_id: &str,
    expected_grammar: &str,
) -> ScodeResult<PackMeta> {
    let table: toml::Table = source
        .parse::<toml::Table>()
        .map_err(|e| pack_toml_err(expected_id, e.to_string()))?;
    let id = table
        .get("id")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| pack_toml_err(expected_id, "field \"id\" must be a string".to_string()))?;
    if id != expected_id {
        return Err(pack_toml_err(
            expected_id,
            format!("field \"id\" is {id:?}, expected {expected_id:?}"),
        ));
    }
    let grammar = table
        .get("grammar")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| {
            pack_toml_err(
                expected_id,
                "field \"grammar\" must be a string".to_string(),
            )
        })?;
    if grammar != expected_grammar {
        return Err(pack_toml_err(
            expected_id,
            format!("field \"grammar\" is {grammar:?}, expected {expected_grammar:?}"),
        ));
    }
    if let Some(version) = table.get("version") {
        let supported = version.as_integer() == Some(1);
        if !supported {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("pack {expected_id:?} pack.toml has unsupported version {version:?}"),
            ));
        }
    }
    let block_comment = match table.get("block_comment") {
        None => None,
        Some(toml::Value::Array(items)) if items.len() == 2 => {
            let open = items.first().and_then(toml::Value::as_str);
            let close = items.get(1).and_then(toml::Value::as_str);
            match (open, close) {
                (Some(open), Some(close)) => Some((open.to_string(), close.to_string())),
                _ => {
                    return Err(pack_toml_err(
                        expected_id,
                        "field \"block_comment\" must be [open, close] strings".to_string(),
                    ));
                }
            }
        }
        Some(_) => {
            return Err(pack_toml_err(
                expected_id,
                "field \"block_comment\" must be [open, close] strings".to_string(),
            ));
        }
    };
    Ok(PackMeta {
        id: id.to_string(),
        extensions: str_array(&table, "extensions", expected_id)?,
        filenames: str_array(&table, "filenames", expected_id)?,
        line_comment: opt_str(&table, "line_comment", expected_id)?,
        block_comment,
        lsp_recipe: opt_str(&table, "lsp", expected_id)?,
    })
}

/// The builtin packs (rust, json), parsed from their embedded
/// `pack.toml` files and ready for [`Pack::compile`]. Fails with
/// `E_PARSE` if an embedded pack.toml is malformed (a build-time
/// content bug, surfaced loudly rather than silently).
pub fn builtin_packs() -> ScodeResult<Vec<PreparedPack>> {
    let rust_meta = parse_pack_toml(RUST_PACK_TOML, "rust", "tree-sitter-rust")?;
    let rust = PreparedPack {
        id: rust_meta.id,
        extensions: rust_meta.extensions,
        filenames: rust_meta.filenames,
        line_comment: rust_meta.line_comment,
        block_comment: rust_meta.block_comment,
        grammar: language_from_fn(tree_sitter_rust::LANGUAGE),
        highlights_query: RUST_HIGHLIGHTS.to_string(),
        folds_query: Some(RUST_FOLDS.to_string()),
        brackets_query: Some(RUST_BRACKETS.to_string()),
        lsp_recipe: rust_meta.lsp_recipe,
    };
    let json_meta = parse_pack_toml(JSON_PACK_TOML, "json", "tree-sitter-json")?;
    let json = PreparedPack {
        id: json_meta.id,
        extensions: json_meta.extensions,
        filenames: json_meta.filenames,
        line_comment: json_meta.line_comment,
        block_comment: json_meta.block_comment,
        grammar: language_from_fn(tree_sitter_json::LANGUAGE),
        highlights_query: JSON_HIGHLIGHTS.to_string(),
        folds_query: Some(JSON_FOLDS.to_string()),
        brackets_query: None,
        lsp_recipe: json_meta.lsp_recipe,
    };
    let typescript_meta =
        parse_pack_toml(TYPESCRIPT_PACK_TOML, "typescript", "tree-sitter-typescript")?;
    let typescript = PreparedPack {
        id: typescript_meta.id,
        extensions: typescript_meta.extensions,
        filenames: typescript_meta.filenames,
        line_comment: typescript_meta.line_comment,
        block_comment: typescript_meta.block_comment,
        grammar: language_from_fn(tree_sitter_typescript::LANGUAGE_TSX),
        highlights_query: TYPESCRIPT_HIGHLIGHTS.to_string(),
        folds_query: Some(TYPESCRIPT_FOLDS.to_string()),
        brackets_query: Some(TYPESCRIPT_BRACKETS.to_string()),
        lsp_recipe: typescript_meta.lsp_recipe,
    };
    let python_meta = parse_pack_toml(PYTHON_PACK_TOML, "python", "tree-sitter-python")?;
    let python = PreparedPack {
        id: python_meta.id,
        extensions: python_meta.extensions,
        filenames: python_meta.filenames,
        line_comment: python_meta.line_comment,
        block_comment: python_meta.block_comment,
        grammar: language_from_fn(tree_sitter_python::LANGUAGE),
        highlights_query: PYTHON_HIGHLIGHTS.to_string(),
        folds_query: Some(PYTHON_FOLDS.to_string()),
        brackets_query: Some(PYTHON_BRACKETS.to_string()),
        lsp_recipe: python_meta.lsp_recipe,
    };
    let markdown_meta = parse_pack_toml(MARKDOWN_PACK_TOML, "markdown", "tree-sitter-md")?;
    let markdown = PreparedPack {
        id: markdown_meta.id,
        extensions: markdown_meta.extensions,
        filenames: markdown_meta.filenames,
        line_comment: markdown_meta.line_comment,
        block_comment: markdown_meta.block_comment,
        grammar: language_from_fn(tree_sitter_md::LANGUAGE),
        highlights_query: MARKDOWN_HIGHLIGHTS.to_string(),
        folds_query: Some(MARKDOWN_FOLDS.to_string()),
        brackets_query: None,
        lsp_recipe: markdown_meta.lsp_recipe,
    };
    let go_meta = parse_pack_toml(GO_PACK_TOML, "go", "tree-sitter-go")?;
    let go = PreparedPack {
        id: go_meta.id,
        extensions: go_meta.extensions,
        filenames: go_meta.filenames,
        line_comment: go_meta.line_comment,
        block_comment: go_meta.block_comment,
        grammar: language_from_fn(tree_sitter_go::LANGUAGE),
        highlights_query: GO_HIGHLIGHTS.to_string(),
        folds_query: Some(GO_FOLDS.to_string()),
        brackets_query: Some(GO_BRACKETS.to_string()),
        lsp_recipe: go_meta.lsp_recipe,
    };
    Ok(vec![rust, json, typescript, python, markdown, go])
}

/// Compiles and registers every builtin pack, returning all
/// warnings (broken optional aspects plus registration
/// conflicts). A pack whose highlights query fails to compile
/// is `E_PARSE` and aborts registration: startup must not
/// silently render a promised language as plain text
/// (docs/prd/050 section 4 readiness rule).
pub fn register_all(registry: &mut Registry) -> ScodeResult<Vec<PackWarning>> {
    let mut warnings = Vec::new();
    for prepared in builtin_packs()? {
        let (pack, mut compile_warnings) = Pack::compile(prepared)?;
        warnings.append(&mut compile_warnings);
        warnings.extend(registry.register(pack)?);
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scode_syntax::Registry;
    use std::path::Path;

    /// ABI assert (ADR-0007/ADR-0011): every builtin grammar must
    /// be accepted by tree-sitter 0.27.3. APIs used, in
    /// tree-sitter 0.27.3 binding_rust/lib.rs: the version range
    /// constants LANGUAGE_VERSION (line 53) and
    /// MIN_COMPATIBLE_LANGUAGE_VERSION (line 58), Language::
    /// abi_version (acceptance inside Parser::set_language,
    /// line 778, which rejects versions outside that range), and
    /// Parser::parse on a one-token source. (The brief's
    /// "tree_sitter_language::LANGUAGE_VERSION" wording refers to
    /// these tree_sitter constants; tree-sitter-language 0.1
    /// exports only the LanguageFn wrapper type.)
    #[test]
    fn builtin_grammar_abis_accepted_by_tree_sitter() {
        let cases: [(&str, tree_sitter::Language, &str, &str); 6] = [
            (
                "rust",
                language_from_fn(tree_sitter_rust::LANGUAGE),
                "fn f() {}",
                "source_file",
            ),
            (
                "json",
                language_from_fn(tree_sitter_json::LANGUAGE),
                "[]",
                "document",
            ),
            (
                "typescript",
                language_from_fn(tree_sitter_typescript::LANGUAGE_TSX),
                "const x = 1;",
                "program",
            ),
            (
                "python",
                language_from_fn(tree_sitter_python::LANGUAGE),
                "x = 1",
                "module",
            ),
            (
                "markdown",
                language_from_fn(tree_sitter_md::LANGUAGE),
                "# title\n\nbody\n",
                "document",
            ),
            (
                "go",
                language_from_fn(tree_sitter_go::LANGUAGE),
                "package main",
                "source_file",
            ),
        ];
        for (name, grammar, source, root_kind) in cases {
            let version = grammar.abi_version();
            assert!(
                (tree_sitter::MIN_COMPATIBLE_LANGUAGE_VERSION..=tree_sitter::LANGUAGE_VERSION)
                    .contains(&version),
                "{name} grammar ABI {version} outside tree-sitter supported range"
            );
            assert!(grammar.is_parseable(), "{name} grammar is not parseable");
            let mut parser = tree_sitter::Parser::new();
            parser
                .set_language(&grammar)
                .unwrap_or_else(|e| panic!("{name} grammar rejected by set_language: {e:?}"));
            let tree = parser
                .parse(source, None)
                .unwrap_or_else(|| panic!("{name} grammar failed to parse one-token source"));
            assert_eq!(tree.root_node().kind(), root_kind, "{name} root kind");
            assert!(!tree.root_node().has_error(), "{name} source has errors");
        }
    }

    #[test]
    fn builtin_packs_metadata() {
        let packs = builtin_packs().unwrap();
        assert_eq!(packs.len(), 6);
        assert_eq!(packs[0].id, "rust");
        assert_eq!(packs[0].extensions, vec!["rs".to_string()]);
        assert_eq!(packs[0].line_comment.as_deref(), Some("//"));
        assert_eq!(
            packs[0].block_comment,
            Some(("/*".to_string(), "*/".to_string()))
        );
        assert_eq!(packs[0].lsp_recipe.as_deref(), Some("rust-analyzer"));
        assert!(packs[0].folds_query.is_some());
        assert!(packs[0].brackets_query.is_some());
        assert_eq!(packs[1].id, "json");
        assert_eq!(packs[1].extensions, vec!["json".to_string()]);
        assert_eq!(packs[1].line_comment, None);
        assert!(packs[1].folds_query.is_some());
        assert_eq!(packs[1].brackets_query, None);
        assert_eq!(packs[2].id, "typescript");
        assert_eq!(
            packs[2].lsp_recipe.as_deref(),
            Some("typescript-language-server")
        );
        assert_eq!(packs[3].id, "python");
        assert_eq!(packs[3].line_comment.as_deref(), Some("#"));
        assert_eq!(packs[4].id, "markdown");
        assert_eq!(packs[4].brackets_query, None);
        assert_eq!(packs[5].id, "go");
        assert!(packs[5].brackets_query.is_some());
    }

    #[test]
    fn register_all_finds_builtin_packs() {
        let mut registry = Registry::new();
        let warnings = register_all(&mut registry).unwrap();
        assert_eq!(warnings, Vec::new());
        assert_eq!(registry.len(), 6);
        let rust = registry.by_path(Path::new("src/main.rs")).unwrap();
        assert_eq!(registry.name(rust), Some("rust"));
        assert_eq!(
            registry.get(rust).unwrap().lsp_recipe.as_deref(),
            Some("rust-analyzer")
        );
        let json = registry.by_path(Path::new("data.JSON")).unwrap();
        assert_eq!(registry.name(json), Some("json"));
        assert_eq!(registry.by_path(Path::new("x.unknown")), None);
        // Modeline + shebang-env resolution against builtin ids.
        assert_eq!(
            registry.by_first_line("// vim: set filetype=json:"),
            Some(json)
        );
        assert_eq!(registry.by_first_line("#!/usr/bin/env rust"), Some(rust));
        assert_eq!(
            registry.by_first_line("#!/usr/bin/env python3"),
            registry.by_name("python")
        );
        assert_eq!(registry.by_first_line("plain text"), None);
    }
}
