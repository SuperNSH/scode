//! The languages tree-sitter covers, how files map to them, and which node kinds count as
//! functions, classes, parameter lists and comments in each grammar.
//!
//! Ported from nsvim `crates/editor-core/src/syntax/langs.rs` (MIT); the grammars themselves
//! are `scode-syntax`'s, so `language()` is gone and a `Lang` is found by file name or by
//! the `scode-syntax` pack id.
//!
//! SPDX-License-Identifier: MIT

/// A language tree-sitter covers, with its node-kind tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    /// Rust.
    Rust,
    /// Python.
    Python,
    /// JavaScript.
    JavaScript,
    /// TypeScript.
    TypeScript,
    /// Tsx.
    Tsx,
    /// Go.
    Go,
    /// C.
    C,
    /// Cpp.
    Cpp,
    /// Java.
    Java,
    /// Ruby.
    Ruby,
    /// Bash.
    Bash,
    /// Json.
    Json,
    /// Lua.
    Lua,
    /// Markdown.
    Markdown,
    /// Toml.
    Toml,
    /// Yaml.
    Yaml,
    /// Html.
    Html,
    /// Css.
    Css,
    /// Xml.
    Xml,
    /// Make.
    Make,
    /// Dockerfile.
    Dockerfile,
    /// Zig.
    Zig,
    /// Php.
    Php,
}

/// The language of a file, by its name, then its extension.
#[must_use]
pub fn lang_for(path: Option<&str>) -> Option<Lang> {
    let path = path?;
    let name = path.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let by_name = match name.as_str() {
        ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile" | "pkgbuild" => {
            Some(Lang::Bash)
        }
        "gemfile" | "rakefile" | "guardfile" | "vagrantfile" => Some(Lang::Ruby),
        "cargo.lock" | "uv.lock" | "poetry.lock" | "pdm.lock" | "pipfile" => Some(Lang::Toml),
        "makefile" | "gnumakefile" | "bsdmakefile" => Some(Lang::Make),
        n if n == "dockerfile"
            || n == "containerfile"
            || n.starts_with("dockerfile.")
            || n.starts_with("containerfile.") =>
        {
            Some(Lang::Dockerfile)
        }
        _ => None,
    };
    if by_name.is_some() {
        return by_name;
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => Lang::Rust,
        "py" | "pyi" | "pyw" => Lang::Python,
        "js" | "mjs" | "cjs" | "jsx" | "javascript" => Lang::JavaScript,
        "ts" | "mts" | "cts" | "typescript" => Lang::TypeScript,
        "tsx" => Lang::Tsx,
        "go" => Lang::Go,
        "c" | "h" => Lang::C,
        "cc" | "cpp" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "h++" | "ipp" => Lang::Cpp,
        "java" => Lang::Java,
        "rb" | "rake" | "gemspec" => Lang::Ruby,
        "sh" | "bash" | "zsh" | "ksh" => Lang::Bash,
        "json" | "jsonc" => Lang::Json,
        "lua" => Lang::Lua,
        "md" | "markdown" | "mkd" | "mdx" => Lang::Markdown,
        "toml" => Lang::Toml,
        "yaml" | "yml" => Lang::Yaml,
        "html" | "htm" | "xhtml" => Lang::Html,
        "css" => Lang::Css,
        "xml" | "svg" | "xsd" | "xsl" | "xslt" | "plist" | "csproj" | "fsproj" | "vcxproj"
        | "props" | "xaml" => Lang::Xml,
        "mk" | "mak" => Lang::Make,
        "dockerfile" | "containerfile" => Lang::Dockerfile,
        "zig" | "zon" => Lang::Zig,
        "php" | "phtml" => Lang::Php,
        _ => return None,
    })
}

impl Lang {
    /// The language of a `scode-syntax` pack id (`rust`, `python`, `typescript`, ...).
    #[must_use]
    pub fn from_pack_id(id: &str) -> Option<Lang> {
        Some(match id {
            "rust" => Lang::Rust,
            "python" => Lang::Python,
            "javascript" => Lang::JavaScript,
            "typescript" => Lang::Tsx,
            "tsx" => Lang::Tsx,
            "go" => Lang::Go,
            "c" => Lang::C,
            "cpp" => Lang::Cpp,
            "java" => Lang::Java,
            "ruby" => Lang::Ruby,
            "bash" => Lang::Bash,
            "json" => Lang::Json,
            "lua" => Lang::Lua,
            "markdown" => Lang::Markdown,
            "toml" => Lang::Toml,
            "yaml" => Lang::Yaml,
            "html" => Lang::Html,
            "css" => Lang::Css,
            "xml" => Lang::Xml,
            "make" => Lang::Make,
            "dockerfile" => Lang::Dockerfile,
            "zig" => Lang::Zig,
            "php" => Lang::Php,
            _ => return None,
        })
    }

    /// Node kinds that are functions, methods or closures.
    /// Node kinds that are functions, methods or closures.
    pub fn functions(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &[
                "function_item",
                "function_signature_item",
                "closure_expression",
            ],
            Lang::Python => &["function_definition", "lambda"],
            Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &[
                "function_declaration",
                "function_expression",
                "function",
                "generator_function_declaration",
                "generator_function",
                "arrow_function",
                "method_definition",
                "method_signature",
                "abstract_method_signature",
                "function_signature",
            ],
            Lang::Go => &["function_declaration", "method_declaration", "func_literal"],
            Lang::C => &["function_definition"],
            Lang::Cpp => &["function_definition", "lambda_expression"],
            Lang::Java => &[
                "method_declaration",
                "constructor_declaration",
                "compact_constructor_declaration",
                "lambda_expression",
            ],
            Lang::Ruby => &["method", "singleton_method", "lambda"],
            Lang::Bash => &["function_definition"],
            Lang::Json => &[],
            Lang::Lua => &["function_declaration", "function_definition"],
            Lang::Zig => &["function_declaration"],
            Lang::Php => &[
                "function_definition",
                "method_declaration",
                "anonymous_function",
                "arrow_function",
            ],
            _ => &[],
        }
    }

    /// Node kinds that are classes, structs, enums, traits, interfaces or impl blocks.
    /// Node kinds that are classes, structs, enums, traits, interfaces or impl blocks.
    pub fn classes(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &[
                "struct_item",
                "enum_item",
                "union_item",
                "trait_item",
                "impl_item",
            ],
            Lang::Python => &["class_definition"],
            Lang::JavaScript => &["class_declaration", "class"],
            Lang::TypeScript | Lang::Tsx => &[
                "class_declaration",
                "class",
                "abstract_class_declaration",
                "interface_declaration",
                "enum_declaration",
                "type_alias_declaration",
            ],
            Lang::Go => &["type_declaration"],
            Lang::C => &["struct_specifier", "union_specifier", "enum_specifier"],
            Lang::Cpp => &[
                "class_specifier",
                "struct_specifier",
                "union_specifier",
                "enum_specifier",
            ],
            Lang::Java => &[
                "class_declaration",
                "interface_declaration",
                "enum_declaration",
                "record_declaration",
                "annotation_type_declaration",
            ],
            Lang::Ruby => &["class", "module", "singleton_class"],
            Lang::Zig => &[
                "struct_declaration",
                "enum_declaration",
                "union_declaration",
            ],
            Lang::Php => &[
                "class_declaration",
                "interface_declaration",
                "trait_declaration",
                "enum_declaration",
            ],
            _ => &[],
        }
    }

    /// Node kinds whose named children are parameters or arguments.
    /// Node kinds whose named children are parameters or arguments.
    pub fn lists(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &[
                "parameters",
                "arguments",
                "closure_parameters",
                "type_parameters",
                "type_arguments",
                "tuple_expression",
                "tuple_pattern",
                "tuple_type",
                "tuple_struct_pattern",
            ],
            Lang::Python => &[
                "parameters",
                "lambda_parameters",
                "argument_list",
                "tuple",
                "tuple_pattern",
                "type_parameter",
            ],
            Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &[
                "formal_parameters",
                "arguments",
                "type_parameters",
                "type_arguments",
                "array_pattern",
            ],
            Lang::Go => &[
                "parameter_list",
                "argument_list",
                "type_parameter_list",
                "type_arguments",
            ],
            Lang::C => &["parameter_list", "argument_list"],
            Lang::Cpp => &[
                "parameter_list",
                "argument_list",
                "template_parameter_list",
                "template_argument_list",
            ],
            Lang::Java => &[
                "formal_parameters",
                "argument_list",
                "type_parameters",
                "type_arguments",
                "inferred_parameters",
            ],
            Lang::Ruby => &[
                "method_parameters",
                "lambda_parameters",
                "block_parameters",
                "argument_list",
            ],
            Lang::Lua | Lang::Zig => &["parameters", "arguments"],
            Lang::Php => &["formal_parameters", "arguments"],
            _ => &[],
        }
    }

    /// Node kinds that are comments.
    /// Node kinds that are comments.
    pub fn comments(self) -> &'static [&'static str] {
        match self {
            Lang::Rust | Lang::Java => &["line_comment", "block_comment"],
            Lang::Css => &["comment", "js_comment"],
            Lang::Xml => &["Comment"],
            _ => &["comment"],
        }
    }

    /// Node kinds that sit above a function or class and belong to it when nothing parts them.
    /// Node kinds that sit above a function or class and belong to it when nothing parts them.
    pub fn attachments(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &["attribute_item"],
            Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &["decorator"],
            Lang::Java => &["marker_annotation", "annotation"],
            Lang::Php => &["attribute_list"],
            Lang::Cpp => &["attribute_declaration"],
            _ => &[],
        }
    }

    /// Whether comment text documents the item below it. Go, Ruby, Bash and Python take any
    /// comment directly above; the C family takes only doc comments.
    /// Whether comment text documents the item below it. Go, Ruby, Bash and Python take any comment directly above; the C family takes only doc comments.
    pub fn is_doc(self, text: &str) -> bool {
        let t = text.trim_start();
        match self {
            Lang::Go | Lang::Ruby | Lang::Bash | Lang::Python => true,
            Lang::Lua => t.starts_with("---"),
            Lang::Rust => (t.starts_with("///") && !t.starts_with("////")) || t.starts_with("/**"),
            _ => t.starts_with("/**") || t.starts_with("///"),
        }
    }

    /// The marker a line comment starts with, or `None` for a block comment.
    /// The marker a line comment starts with, or `None` for a block comment.
    pub fn line_marker(self, text: &str) -> Option<&'static str> {
        let t = text.trim_start();
        let markers: &[&'static str] = match self {
            Lang::Python
            | Lang::Ruby
            | Lang::Bash
            | Lang::Toml
            | Lang::Yaml
            | Lang::Make
            | Lang::Dockerfile => &["#"],
            Lang::Html | Lang::Xml | Lang::Css => &[],
            Lang::Lua => &["---", "--"],
            Lang::Php => &["///", "//", "#"],
            _ => &["///", "//!", "//"],
        };
        if matches!(self, Lang::Lua) && t.starts_with("--[") {
            return None;
        }
        markers.iter().copied().find(|m| t.starts_with(m))
    }
}
