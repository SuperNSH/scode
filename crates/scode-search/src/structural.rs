//! Structural search with ast-grep (PRD 050 §6).
//!
//! Verified against the pinned sources
//! (`~/.cargo/registry/src/*/ast-grep-core-0.51.4`,
//! `ast-grep-language-0.51.4`): ast-grep-core 0.51.4 has **no**
//! `Rule` type and no serde feature, and the language enum is
//! `SupportLang` (not `SupportLanguage`). YAML rules are therefore
//! parsed with `serde-saphyr` into this crate's [`RuleSpec`] and
//! compiled programmatically onto core primitives:
//! `Pattern::try_new` for `pattern`, `KindMatcher::try_new` for
//! `kind`, `regex` for `matches`/`constraints`, and explicit
//! ancestor (`inside`) / descendant (`has`) / self-negation
//! (`not`) evaluation for the relational fields, composing
//! `all`/`any` by hand. Semantics follow ast-grep's documented
//! rule fields; where they differ from the upstream config crate
//! the difference is noted on [`RuleSpec`].
//!
//! Fuel: one counter per file charges every top-level node,
//! every pattern/kind attempt (including inside `all`/`any`/
//! `not`), every relational ancestor/descendant visit
//! (W9 M4), and every sibling visited while resolving a
//! `field:` relational edge (W11 N2). Exceeding `fuel_nodes` (default 2_000_000,
//! PRD 050 \u00a76) aborts the search with `E_UNSUPPORTED`
//! ("rule too expensive"). Cancellation is checked on the
//! same counter every 2_048 charges. Files > 2 MiB are skipped unless
//! `opt_in_large`. Rewrites are dry-run only: matches carry a
//! `fix_preview` fragment, and [`build_apply_plan`] turns matches
//! into an [`ApplyPlan`] whose edits come from
//! `scode_doc::diff_strs(old, fixed)`; this crate never writes
//! files.

use crate::cancel::CancelToken;
use crate::pool;
use crate::text::index_paths;
use crate::{SearchReport, TextRange};
use ast_grep_core::matcher::{KindMatcher, MatcherExt};
use ast_grep_core::meta_var::{MetaVarEnv, MetaVariable};
use ast_grep_core::tree_sitter::StrDoc;
use ast_grep_core::{Language, Node, Pattern};
use ast_grep_language::{LanguageExt, SupportLang};
use scode_index::FileIndex;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_syntax::{LanguageId, Registry};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Language identifier for structural queries: the interned
/// `scode_syntax::LanguageId`. It is only meaningful together
/// with the [`Registry`] that minted it, which is why
/// `search_structural` takes the registry explicitly.
pub type LangId = LanguageId;

/// Resolves a registry-minted [`LangId`] to an ast-grep
/// [`SupportLang`] via the registry's pack name (`"rust"`,
/// `"json"`, ...). Unknown ids and unsupported pack names are
/// `E_UNSUPPORTED`.
pub fn support_lang_for(registry: &Registry, id: LangId) -> ScodeResult<SupportLang> {
    let name = registry.name(id).ok_or_else(|| {
        ScodeError::new(
            ErrorCode::Unsupported,
            format!("unknown language id {id} (not in registry)"),
        )
    })?;
    support_lang_from_name(name)
}

/// Resolves a language/pack name or alias (`"rust"`, `"rs"`,
/// `"json"`) to a [`SupportLang`]. Only languages whose
/// tree-sitter parser is compiled into `ast-grep-language` for
/// this crate (Rust and JSON) resolve; anything else is
/// `E_UNSUPPORTED` naming the request.
pub fn support_lang_from_name(name: &str) -> ScodeResult<SupportLang> {
    let lower = name.to_ascii_lowercase();
    lower.parse::<SupportLang>().map_err(|e| {
        ScodeError::new(
            ErrorCode::Unsupported,
            format!("structural search language {name:?} is not supported: {e}"),
        )
    })
}

/// Best-effort language from a file path via ast-grep's extension
/// table. `None` for unsupported extensions.
#[must_use]
pub fn support_lang_from_path(path: &Path) -> Option<SupportLang> {
    <SupportLang as Language>::from_path(path)
}

fn parse_err(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

/// One entry of [`RuleSpec::constraints`]: either a bare regex
/// string (`X: "^a+$"`) or the object form (`X: {regex: "^a+$"}`),
/// matching ast-grep's two YAML spellings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstraintSpec {
    /// Regex applied (as a search) to the captured text.
    Regex(String),
    /// Object form carrying the regex under `regex`.
    Detailed {
        /// The regex source.
        regex: String,
    },
}

impl ConstraintSpec {
    /// The regex source of this constraint.
    #[must_use]
    pub fn regex_source(&self) -> &str {
        match self {
            ConstraintSpec::Regex(s) => s,
            ConstraintSpec::Detailed { regex } => regex,
        }
    }
}

impl<'de> serde::Deserialize<'de> for ConstraintSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Object { regex: String },
        }
        Ok(match Raw::deserialize(deserializer)? {
            Raw::Text(s) => ConstraintSpec::Regex(s),
            Raw::Object { regex } => ConstraintSpec::Detailed { regex },
        })
    }
}

/// Relational search bound (`stopBy:` in YAML), following
/// upstream ast-grep: `neighbor` (default) limits the search
/// to the parent / direct children, `end` lifts the limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
pub enum StopBy {
    /// Only the immediate parent (inside) or children (has).
    #[default]
    #[serde(rename = "neighbor")]
    Neighbor,
    /// All ancestors (inside) or descendants (has).
    #[serde(rename = "end")]
    End,
}

/// A YAML structural rule (ast-grep `rule:` object) parsed with
/// `serde-saphyr`:
///
/// ```yaml
/// pattern: "let $X = $Y;"
/// inside:
///   pattern: "fn $F($$$A) { $$$B }"
/// has:
///   pattern: "add($$$A)"
/// not:
///   pattern: "let $X = 0;"
/// matches: "^let"
/// constraints:
///   X: "^x$"
/// ```
///
/// Field semantics: `pattern`/`kind` are the positive term
/// (both given: both must hold). `inside` requires an ancestor
/// matching the sub-rule and `has` a descendant matching it,
/// both with upstream ast-grep bounds: by default `stopBy:
/// neighbor` considers only the parent (inside) or direct
/// children (has); `stopBy: end` considers all ancestors /
/// descendants. An optional `field:` restricts the relational
/// step to the named tree-sitter field (the matched ancestor
/// must be reached via that field edge; for `has`, only
/// children in that field are searched). `stopBy`/`field` are
/// rejected outside `inside`/`has` sub-rules. `not` requires
/// the candidate itself *not* matching it. `all`/`any` compose
/// sub-rules against the candidate node. `matches` (alias:
/// upstream `regex`) is a regex searched in the node's text.
/// `constraints` keys are capture names (with or without `$`);
/// the regex must search-match at least one capture of that
/// name. A rule with only relational fields matches every node
/// satisfying them (match-all base). `fix` is a replacement
/// template over captured variables (`$NAME`, `$$$NAME`).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    /// ast-grep pattern source, e.g. `fn $NAME($$$ARGS) { $$$BODY }`.
    #[serde(default)]
    pub pattern: Option<String>,
    /// Tree-sitter node kind, e.g. `function_item`.
    #[serde(default)]
    pub kind: Option<String>,
    /// Ancestor must match this sub-rule.
    #[serde(default)]
    pub inside: Option<Box<RuleSpec>>,
    /// Some descendant must match this sub-rule.
    #[serde(default)]
    pub has: Option<Box<RuleSpec>>,
    /// Candidate itself must not match this sub-rule.
    #[serde(default)]
    pub not: Option<Box<RuleSpec>>,
    /// Relational bound for this rule when used as an
    /// `inside`/`has` sub-rule (`stopBy:`). `None` means the
    /// upstream default (`neighbor`). Rejected elsewhere.
    #[serde(default, rename = "stopBy")]
    pub stop_by: Option<StopBy>,
    /// Tree-sitter field name restricting the relational step
    /// when used as an `inside`/`has` sub-rule. Rejected
    /// elsewhere and when the language has no such field.
    #[serde(default)]
    pub field: Option<String>,
    /// All sub-rules must match the candidate.
    #[serde(default)]
    pub all: Vec<RuleSpec>,
    /// At least one sub-rule must match the candidate.
    #[serde(default)]
    pub any: Vec<RuleSpec>,
    /// Regex that must search-match in the candidate's text.
    /// Upstream ast-grep spells this field `regex:`.
    #[serde(default, alias = "regex")]
    pub matches: Option<String>,
    /// Capture name -> regex constraint on the captured text.
    #[serde(default)]
    pub constraints: BTreeMap<String, ConstraintSpec>,
    /// Replacement template for dry-run rewrite previews.
    #[serde(default)]
    pub fix: Option<String>,
}

impl RuleSpec {
    /// Parses a YAML rule document with `serde-saphyr`.
    /// Malformed YAML is `E_PARSE` carrying the offending text.
    pub fn from_yaml(src: &str) -> ScodeResult<Self> {
        let spec: RuleSpec = serde_saphyr::from_str(src).map_err(|e| {
            parse_err(format!(
                "invalid YAML structural rule {}: {e}",
                excerpt(src)
            ))
        })?;
        Ok(spec)
    }
}

fn excerpt(src: &str) -> String {
    let mut end = 200.min(src.len());
    while end > 0 && !src.is_char_boundary(end) {
        end -= 1;
    }
    format!("{:?}", &src[..end])
}

/// A compiled pattern rule over one ast-grep parser. Produced by
/// [`StructuralQuery::validate`] checks internally; exposed so
/// callers can pre-validate once and reuse the diagnostics.
#[derive(Debug, Clone)]
pub struct StructuralQuery {
    /// Registry-minted language id (see [`LangId`]).
    pub language: LangId,
    /// ast-grep pattern source; used when `rule` is `None`, or to
    /// fill a missing `rule.pattern`.
    pub pattern: String,
    /// Optional YAML rule; takes precedence over `pattern`
    /// except for the fill-in above.
    pub rule: Option<RuleSpec>,
    /// Replacement template when the rule has no `fix`.
    pub fix: Option<String>,
    /// Search files > 2 MiB (default skip, PRD 050 §6).
    pub opt_in_large: bool,
    /// Maximum matches delivered before truncation.
    pub max_results: usize,
    /// Per-file tree-node visit budget ("fuel"). Counts every
    /// pattern/kind attempt and relational ancestor/descendant
    /// visit, not just top-level DFS nodes (W9 M4).
    pub fuel_nodes: u64,
    /// Follow symlinked files/directories during the walk and
    /// in index enumeration (default false, PRD 090 \u00a75). With an
    /// index supplied, files under a directory symlink are never
    /// enumerated by `scode-index` and are missed even when set
    /// (W11 N4). An explicitly passed symlink file as the root
    /// is searched even when this is false, on both paths (W13 L1).
    pub follow_symlinks: bool,
}

impl Default for StructuralQuery {
    fn default() -> Self {
        Self {
            language: LanguageId::new(0),
            pattern: String::new(),
            rule: None,
            fix: None,
            opt_in_large: false,
            max_results: crate::DEFAULT_MAX_RESULTS,
            fuel_nodes: crate::DEFAULT_FUEL_NODES,
            follow_symlinks: false,
        }
    }
}

impl StructuralQuery {
    /// Creates a plain pattern query for `language`.
    #[must_use]
    pub fn new(language: LangId, pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            language,
            ..Self::default()
        }
    }

    fn effective_spec(&self) -> ScodeResult<RuleSpec> {
        if let Some(mut rule) = self.rule.clone() {
            if rule.pattern.is_none() && !self.pattern.is_empty() {
                rule.pattern = Some(self.pattern.clone());
            }
            if rule.fix.is_none() {
                rule.fix = self.fix.clone();
            }
            Ok(rule)
        } else if !self.pattern.is_empty() {
            Ok(RuleSpec {
                pattern: Some(self.pattern.clone()),
                fix: self.fix.clone(),
                ..RuleSpec::default()
            })
        } else {
            Err(parse_err(
                "structural query needs a pattern or a rule".to_string(),
            ))
        }
    }

    /// Resolves the language against `registry` and compiles the
    /// effective rule, surfacing every parse/validation problem
    /// (`E_PARSE` for bad pattern/kind/regex/fix/constraint/empty
    /// rule, `E_UNSUPPORTED` for an unresolvable language) before
    /// any file is read.
    pub fn validate(&self, registry: &Registry) -> ScodeResult<()> {
        let lang = support_lang_for(registry, self.language)?;
        let spec = self.effective_spec()?;
        compile_spec(&spec, lang, 0, false)?;
        Ok(())
    }
}

/// One structural match. `range` is absolute in the file in
/// UTF-16 units, half-open. `fix_preview` is the expanded
/// replacement fragment for the matched node when a `fix`
/// template applies (dry run only — see [`build_apply_plan`]).
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralMatch {
    /// File containing the match.
    pub path: PathBuf,
    /// Absolute UTF-16 range of the matched node, half-open.
    pub range: TextRange,
    /// Matched node text.
    pub matched_text: Box<str>,
    /// `(capture name, absolute UTF-16 range)` pairs; multi
    /// captures (`$$$VAR`) contribute one entry per node.
    pub captures: Vec<(String, TextRange)>,
    /// Expanded fix fragment, when a fix template applies.
    pub fix_preview: Option<Box<str>>,
}

/// Receiver for structural results; mirror of
/// [`crate::MatchSink`] for [`StructuralMatch`].
pub trait StructuralSink {
    /// Called once per file, in walk order, before its matches.
    /// `false` stops the search.
    fn on_file(&mut self, path: &Path) -> bool;
    /// Called per match. `false` stops the search.
    fn on_match(&mut self, m: &StructuralMatch) -> bool;
    /// Called after a file's emitted matches, with exactly the
    /// matches delivered via `on_match` for this file. Not
    /// called after `on_match` returns `false` or on cancel.
    fn on_file_done(&mut self, path: &Path, matches: &[StructuralMatch]);
    /// Whether this sink considers itself truncated.
    fn truncated(&self) -> bool {
        false
    }
}

/// A dry-run rewrite plan for one file: the fixed text plus the
/// edits `scode_doc::diff_strs(old, fixed)` produces for it.
/// Handed back to the caller to apply through the workspace file
/// service; this crate never writes files itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyPlan {
    /// File the plan applies to.
    pub path: PathBuf,
    /// Full fixed file text.
    pub fixed_text: Box<str>,
    /// UTF-16 edits from pre-edit to fixed coordinates.
    pub utf16_edits: scode_proto::EditList,
    /// Byte edits from pre-edit to fixed coordinates.
    pub byte_edits: scode_proto::ByteEditList,
}

/// Builds an [`ApplyPlan`] from the matches of one file in
/// `source`: replacements (`fix_preview` over each match's
/// range) are spliced in ascending order (overlaps are
/// `E_CONFLICT`), then the plan's edits are exactly
/// `diff_strs(source, fixed_text)` from `scode-doc`. Every
/// match's range must still hold `matched_text` in `source`;
/// a file changed since the search is `E_CONFLICT`.
pub fn build_apply_plan(
    path: &Path,
    source: &str,
    matches: &[StructuralMatch],
) -> ScodeResult<ApplyPlan> {
    let mut spans: Vec<(u32, u32, &str, &str)> = Vec::with_capacity(matches.len());
    for m in matches {
        if m.path != path {
            return Err(parse_err(format!(
                "match path {} does not match plan path {}",
                m.path.display(),
                path.display()
            )));
        }
        let Some(fix) = &m.fix_preview else {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                "match has no fix preview; nothing to apply".to_string(),
            ));
        };
        spans.push((
            m.range.start,
            m.range.end,
            fix.as_ref(),
            m.matched_text.as_ref(),
        ));
    }
    spans.sort_by_key(|(s, _, _, _)| *s);
    let mut fixed = String::with_capacity(source.len());
    let mut cursor_byte = 0usize;
    let mut prev_end_utf16: Option<u32> = None;
    for (start_u16, end_u16, replacement, matched) in &spans {
        if prev_end_utf16.is_some_and(|e| *start_u16 < e) {
            return Err(ScodeError::conflict(
                "overlapping structural matches cannot form an apply plan".to_string(),
            ));
        }
        prev_end_utf16 = Some(*end_u16);
        let start_byte = scode_doc::utf16_to_byte_in_str(source, *start_u16 as usize)?;
        let end_byte = scode_doc::utf16_to_byte_in_str(source, *end_u16 as usize)?;
        if start_byte < cursor_byte || end_byte < start_byte {
            return Err(ScodeError::conflict(
                "structural matches are not in ascending order".to_string(),
            ));
        }
        if &source[start_byte..end_byte] != *matched {
            return Err(ScodeError::conflict(format!(
                "{} changed since the structural search; search again",
                path.display()
            )));
        }
        fixed.push_str(&source[cursor_byte..start_byte]);
        fixed.push_str(replacement);
        cursor_byte = end_byte;
    }
    fixed.push_str(&source[cursor_byte..]);
    let config = scode_proto::DocumentConfig::default();
    let mut scratch = scode_doc::DiffScratch::new();
    let diff = scode_doc::diff_strs(source, &fixed, &config, &mut scratch);
    Ok(ApplyPlan {
        path: path.to_path_buf(),
        fixed_text: fixed.into_boxed_str(),
        utf16_edits: diff.utf16_edits,
        byte_edits: diff.byte_edits,
    })
}

#[derive(Debug, Clone)]
struct Capture {
    name: String,
    start: usize,
    end: usize,
    text: String,
}

#[derive(Clone)]
struct CompiledRelation {
    rule: Box<CompiledRule>,
    stop_by: StopBy,
    field_id: Option<u16>,
}

#[derive(Clone)]
struct CompiledRule {
    pattern: Option<Pattern>,
    kind: Option<KindMatcher>,
    inside: Option<Box<CompiledRelation>>,
    has: Option<Box<CompiledRelation>>,
    not: Option<Box<CompiledRule>>,
    all: Vec<CompiledRule>,
    any: Vec<CompiledRule>,
    matches_re: Option<regex::Regex>,
    constraints: Vec<(String, regex::Regex)>,
    fix: Option<String>,
    defined_vars: HashSet<String>,
}

fn strip_dollar(name: &str) -> &str {
    name.strip_prefix('$').unwrap_or(name)
}

fn compile_spec(
    spec: &RuleSpec,
    lang: SupportLang,
    depth: usize,
    in_relation: bool,
) -> ScodeResult<CompiledRule> {
    // stopBy/field are meaningful only on inside/has sub-rules;
    // accepting them elsewhere would silently ignore them.
    if !in_relation && (spec.stop_by.is_some() || spec.field.is_some()) {
        return Err(parse_err(
            "stopBy/field are only valid inside inside/has relational rules".to_string(),
        ));
    }
    if let Some(field) = &spec.field
        && lang.field_to_id(field).is_none()
    {
        return Err(parse_err(format!(
            "relational rule contains invalid field {field:?}"
        )));
    }
    if depth > 32 {
        return Err(parse_err(
            "structural rule nesting exceeds 32 levels".to_string(),
        ));
    }
    let has_positive = spec.pattern.is_some()
        || spec.kind.is_some()
        || !spec.all.is_empty()
        || !spec.any.is_empty()
        || spec.inside.is_some()
        || spec.has.is_some();
    if !has_positive {
        return Err(parse_err(
            "structural rule must specify one of pattern, kind, inside, has, all, any".to_string(),
        ));
    }
    let pattern = match &spec.pattern {
        Some(src) => {
            let p = Pattern::try_new(src, lang)
                .map_err(|e| parse_err(format!("invalid structural pattern {src:?}: {e}")))?;
            if p.has_error() {
                return Err(parse_err(format!(
                    "invalid structural pattern {src:?}: parses as ERROR"
                )));
            }
            Some(p)
        }
        None => None,
    };
    let kind = match &spec.kind {
        Some(k) => Some(
            KindMatcher::try_new(k, lang)
                .map_err(|e| parse_err(format!("invalid node kind {k:?}: {e}")))?,
        ),
        None => None,
    };
    let matches_re = match &spec.matches {
        Some(src) => Some(
            regex::Regex::new(src)
                .map_err(|e| parse_err(format!("invalid matches regex {src:?}: {e}")))?,
        ),
        None => None,
    };
    let compile_relation = |s: &RuleSpec| -> ScodeResult<CompiledRelation> {
        let rule = compile_spec(s, lang, depth + 1, true)?;
        Ok(CompiledRelation {
            rule: Box::new(rule),
            stop_by: s.stop_by.unwrap_or_default(),
            field_id: s.field.as_deref().and_then(|f| lang.field_to_id(f)),
        })
    };
    let inside = spec
        .inside
        .as_ref()
        .map(|s| compile_relation(s))
        .transpose()?
        .map(Box::new);
    let has = spec
        .has
        .as_ref()
        .map(|s| compile_relation(s))
        .transpose()?
        .map(Box::new);
    let not = spec
        .not
        .as_ref()
        .map(|s| compile_spec(s, lang, depth + 1, false))
        .transpose()?
        .map(Box::new);
    let mut all = Vec::with_capacity(spec.all.len());
    for s in &spec.all {
        all.push(compile_spec(s, lang, depth + 1, false)?);
    }
    let mut any = Vec::with_capacity(spec.any.len());
    for s in &spec.any {
        any.push(compile_spec(s, lang, depth + 1, false)?);
    }
    let mut defined_vars: HashSet<String> = HashSet::new();
    if let Some(p) = &pattern {
        for v in p.defined_vars() {
            defined_vars.insert(v.to_string());
        }
    }
    // inside/has captures are retained by eval_rule, so their
    // variables count as defined here. `not` captures are
    // discarded (eval only tests existence), so variables
    // defined only inside `not` must not validate constraints
    // or fix templates at this level (W9 L6).
    for c in [&inside, &has].into_iter().flatten() {
        defined_vars.extend(c.rule.defined_vars.iter().cloned());
    }
    for c in &all {
        defined_vars.extend(c.defined_vars.iter().cloned());
    }
    // Must-defined analysis (W11 N3): `defined_vars` is the set of
    // variables guaranteed captured whenever this rule matches.
    // `all` branches all run, so their sets union; `any` runs only
    // the taken branch, so only the intersection of branch sets is
    // guaranteed - a fix/constraint variable defined by just one
    // branch would expand empty / fail silently on other branches.
    if let Some((first, rest)) = any.split_first() {
        let mut must: HashSet<String> = first.defined_vars.clone();
        for branch in rest {
            must.retain(|v| branch.defined_vars.contains(v));
        }
        defined_vars.extend(must);
    }
    let mut constraints = Vec::with_capacity(spec.constraints.len());
    for (var, constraint) in &spec.constraints {
        let name = strip_dollar(var).to_string();
        let src = constraint.regex_source();
        let re = regex::Regex::new(src).map_err(|e| {
            parse_err(format!(
                "invalid constraint regex {src:?} for capture {var:?}: {e}"
            ))
        })?;
        if !defined_vars.contains(&name) {
            return Err(parse_err(format!(
                "constraint refers to uncaptured variable {var:?} (captured: {defined_vars:?})"
            )));
        }
        constraints.push((name, re));
    }
    if let Some(fix) = &spec.fix {
        for var in scan_fix_vars(fix) {
            if !defined_vars.contains(&var) {
                return Err(parse_err(format!(
                    "fix template refers to uncaptured variable ${var}"
                )));
            }
        }
    }
    Ok(CompiledRule {
        pattern,
        kind,
        inside,
        has,
        not,
        all,
        any,
        matches_re,
        constraints,
        fix: spec.fix.clone(),
        defined_vars,
    })
}

type Doc = StrDoc<SupportLang>;

fn captures_from_env(env: &MetaVarEnv<'_, Doc>) -> Vec<Capture> {
    let mut out = Vec::new();
    for var in env.get_matched_variables() {
        match var {
            MetaVariable::Capture(name, _) => {
                if let Some(node) = env.get_match(&name) {
                    let range = node.range();
                    out.push(Capture {
                        name: name.clone(),
                        start: range.start,
                        end: range.end,
                        text: node.text().into_owned(),
                    });
                }
            }
            MetaVariable::MultiCapture(name) => {
                for node in env.get_multiple_matches(&name) {
                    let range = node.range();
                    out.push(Capture {
                        name: name.clone(),
                        start: range.start,
                        end: range.end,
                        text: node.text().into_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn extend_dedup(dst: &mut Vec<Capture>, src: Vec<Capture>) {
    for c in src {
        if !dst
            .iter()
            .any(|o| o.name == c.name && o.start == c.start && o.end == c.end)
        {
            dst.push(c);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FuelAbort {
    Exhausted,
    Cancelled,
}

struct Fuel<'a> {
    used: u64,
    limit: u64,
    cancel: &'a CancelToken,
    generation: u64,
}

impl Fuel<'_> {
    fn charge(&mut self) -> Result<(), FuelAbort> {
        self.used += 1;
        if self.used > self.limit {
            return Err(FuelAbort::Exhausted);
        }
        if self.used.is_multiple_of(2048) && !self.cancel.is_current(self.generation) {
            return Err(FuelAbort::Cancelled);
        }
        Ok(())
    }
}

type EvalResult = Result<Option<Vec<Capture>>, FuelAbort>;

/// Whether `target_id` is among `parent`'s children reached via
/// `field_id`, charging fuel for every sibling visited (W11 N2).
/// This mirrors ast-grep's `field_children` cursor scan manually:
/// the iterator form steps through non-field siblings internally,
/// which previously escaped fuel accounting entirely (a block of
/// 2,000 statements cost 2,000 uncharged steps per candidate).
fn child_in_field_checked(
    parent: &Node<'_, Doc>,
    field_id: u16,
    target_id: usize,
    fuel: &mut Fuel<'_>,
) -> Result<bool, FuelAbort> {
    let inner = parent.get_inner_node();
    let mut cursor = inner.walk();
    if !cursor.goto_first_child() {
        return Ok(false);
    }
    loop {
        fuel.charge()?;
        if cursor.field_id().is_some_and(|f| f.get() == field_id) && cursor.node().id() == target_id
        {
            return Ok(true);
        }
        if !cursor.goto_next_sibling() {
            return Ok(false);
        }
    }
}

fn eval_inside(
    relation: &CompiledRelation,
    node: &Node<'_, Doc>,
    fuel: &mut Fuel<'_>,
) -> EvalResult {
    match relation.stop_by {
        StopBy::Neighbor => {
            let Some(parent) = node.parent() else {
                return Ok(None);
            };
            fuel.charge()?;
            if let Some(field_id) = relation.field_id
                && !child_in_field_checked(&parent, field_id, node.node_id(), fuel)?
            {
                return Ok(None);
            }
            eval_rule(&relation.rule, &parent, fuel)
        }
        StopBy::End => {
            let mut prev_id = node.node_id();
            for ancestor in node.ancestors() {
                fuel.charge()?;
                let step_ok = match relation.field_id {
                    None => true,
                    Some(field_id) => child_in_field_checked(&ancestor, field_id, prev_id, fuel)?,
                };
                prev_id = ancestor.node_id();
                if !step_ok {
                    continue;
                }
                if let Some(caps) = eval_rule(&relation.rule, &ancestor, fuel)? {
                    return Ok(Some(caps));
                }
            }
            Ok(None)
        }
    }
}

fn eval_has(relation: &CompiledRelation, node: &Node<'_, Doc>, fuel: &mut Fuel<'_>) -> EvalResult {
    match (relation.stop_by, relation.field_id) {
        (StopBy::Neighbor, Some(field_id)) => {
            // Manual sibling scan (W11 N2): charge every sibling
            // visited, including non-field ones the
            // `children_by_field_id` iterator would step over
            // internally. The cursor walks in lockstep with
            // `children()` (same tree-sitter child order).
            let inner = node.get_inner_node();
            let mut cursor = inner.walk();
            if cursor.goto_first_child() {
                for child in node.children() {
                    fuel.charge()?;
                    let in_field = cursor.field_id().is_some_and(|f| f.get() == field_id);
                    debug_assert_eq!(cursor.node().id(), child.node_id());
                    if in_field && let Some(caps) = eval_rule(&relation.rule, &child, fuel)? {
                        return Ok(Some(caps));
                    }
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                }
            }
            Ok(None)
        }
        (StopBy::Neighbor, None) => {
            for child in node.children() {
                if let Some(caps) = eval_rule(&relation.rule, &child, fuel)? {
                    return Ok(Some(caps));
                }
            }
            Ok(None)
        }
        (StopBy::End, Some(field_id)) => {
            let inner = node.get_inner_node();
            let mut cursor = inner.walk();
            if cursor.goto_first_child() {
                for child in node.children() {
                    fuel.charge()?;
                    let in_field = cursor.field_id().is_some_and(|f| f.get() == field_id);
                    debug_assert_eq!(cursor.node().id(), child.node_id());
                    if in_field {
                        for descendant in child.dfs() {
                            if let Some(caps) = eval_rule(&relation.rule, &descendant, fuel)? {
                                return Ok(Some(caps));
                            }
                        }
                    }
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                }
            }
            Ok(None)
        }
        (StopBy::End, None) => {
            for descendant in node.dfs().skip(1) {
                if let Some(caps) = eval_rule(&relation.rule, &descendant, fuel)? {
                    return Ok(Some(caps));
                }
            }
            Ok(None)
        }
    }
}
fn eval_rule(rule: &CompiledRule, node: &Node<'_, Doc>, fuel: &mut Fuel<'_>) -> EvalResult {
    fuel.charge()?;
    let mut captures: Vec<Capture> = Vec::new();
    if let Some(pattern) = &rule.pattern {
        let Some(matched) = pattern.match_node(node.clone()) else {
            return Ok(None);
        };
        extend_dedup(&mut captures, captures_from_env(matched.get_env()));
    }
    if let Some(kind) = &rule.kind
        && kind.match_node(node.clone()).is_none()
    {
        return Ok(None);
    }
    for sub in &rule.all {
        let Some(sub_caps) = eval_rule(sub, node, fuel)? else {
            return Ok(None);
        };
        extend_dedup(&mut captures, sub_caps);
    }
    if !rule.any.is_empty() {
        let mut any_ok = false;
        for sub in &rule.any {
            if let Some(sub_caps) = eval_rule(sub, node, fuel)? {
                extend_dedup(&mut captures, sub_caps);
                any_ok = true;
                break;
            }
        }
        if !any_ok {
            return Ok(None);
        }
    }
    if let Some(inside) = &rule.inside {
        let Some(caps) = eval_inside(inside, node, fuel)? else {
            return Ok(None);
        };
        extend_dedup(&mut captures, caps);
    }
    if let Some(has) = &rule.has {
        let Some(caps) = eval_has(has, node, fuel)? else {
            return Ok(None);
        };
        extend_dedup(&mut captures, caps);
    }
    if let Some(not) = &rule.not
        && eval_rule(not, node, fuel)?.is_some()
    {
        return Ok(None);
    }
    if let Some(re) = &rule.matches_re
        && !re.is_match(&node.text())
    {
        return Ok(None);
    }
    for (var, re) in &rule.constraints {
        let mut satisfied = false;
        for c in captures.iter().filter(|c| &c.name == var) {
            if re.is_match(&c.text) {
                satisfied = true;
                break;
            }
        }
        if !satisfied {
            return Ok(None);
        }
    }
    Ok(Some(captures))
}

fn scan_fix_vars(template: &str) -> Vec<String> {
    let bytes = template.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'$' {
            i += 1;
            continue;
        }
        let mut dollars = 0usize;
        while i + dollars < bytes.len() && bytes[i + dollars] == b'$' {
            dollars += 1;
        }
        let name_start = i + dollars;
        let mut name_end = name_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_')
        {
            name_end += 1;
        }
        if dollars != 2
            && name_end > name_start
            && (bytes[name_start].is_ascii_alphabetic() || bytes[name_start] == b'_')
        {
            let name = template[name_start..name_end].to_string();
            if !out.contains(&name) {
                out.push(name);
            }
        }
        i = if name_end > name_start {
            name_end
        } else {
            i + dollars
        };
    }
    out
}

/// Expands a fix template against captures. `$NAME` expands to the
/// (first) capture text, `$$$NAME` to all captures of that name
/// joined with `", "`. Unknown variables expand to empty (query
/// validation rejects them when a pattern defines the variable
/// set, so this is only a defensive fallback).
fn expand_fix(template: &str, captures: &[Capture]) -> String {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'$' {
            // Push one full UTF-8 char.
            let rest = &template[i..];
            let ch_len = rest.chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[..ch_len]);
            i += ch_len;
            continue;
        }
        let mut dollars = 0usize;
        while i + dollars < bytes.len() && bytes[i + dollars] == b'$' {
            dollars += 1;
        }
        let name_start = i + dollars;
        let mut name_end = name_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_')
        {
            name_end += 1;
        }
        let valid_name = name_end > name_start
            && (bytes[name_start].is_ascii_alphabetic() || bytes[name_start] == b'_');
        if dollars == 2 || !valid_name {
            out.push_str(&template[i..i + dollars]);
            i += dollars;
            continue;
        }
        let name = &template[name_start..name_end];
        if dollars == 1 {
            if let Some(c) = captures.iter().find(|c| c.name == name) {
                out.push_str(&c.text);
            }
        } else {
            let parts: Vec<&str> = captures
                .iter()
                .filter(|c| c.name == name)
                .map(|c| c.text.as_str())
                .collect();
            out.push_str(&parts.join(", "));
        }
        i = name_end;
    }
    out
}

#[derive(Debug, Default)]
struct EmitCounters {
    emitted: usize,
    truncated: bool,
}

struct EmitState<'a> {
    sink: &'a mut dyn StructuralSink,
    max_results: usize,
    counters: Arc<std::sync::Mutex<EmitCounters>>,
    cancel: CancelToken,
    generation: u64,
}

impl EmitState<'_> {
    fn emit_file(&mut self, path: &Path, items: Vec<StructuralMatch>) -> bool {
        {
            let mut counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
            if counters.emitted >= self.max_results && !items.is_empty() {
                counters.truncated = true;
                return false;
            }
        }
        if !self.sink.on_file(path) {
            return false;
        }
        for (idx, m) in items.iter().enumerate() {
            if !self.cancel.is_current(self.generation) {
                return false;
            }
            {
                let mut counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
                if counters.emitted >= self.max_results {
                    counters.truncated = true;
                    drop(counters);
                    self.sink.on_file_done(path, &items[..idx]);
                    return false;
                }
                counters.emitted += 1;
            }
            if !self.sink.on_match(m) {
                return false;
            }
        }
        if !self.cancel.is_current(self.generation) {
            return false;
        }
        self.sink.on_file_done(path, &items);
        true
    }
}

/// Unified walker/index language filter (W9 L7): ast-grep's
/// extension table OR the registry's (case-insensitive
/// extensions, exact filenames), snapshotted into owned sets
/// that resolve to the requested language id so worker and
/// walker threads share one predicate without borrowing the
/// registry.
#[derive(Clone)]
struct LangFileFilter {
    lang: SupportLang,
    exts: Arc<HashSet<String>>,
    files: Arc<HashSet<String>>,
}

impl LangFileFilter {
    fn new(registry: &Registry, want: LangId, lang: SupportLang) -> Self {
        let (exts, files) = match registry.get(want) {
            Some(pack) => (pack.extensions.clone(), pack.filenames.clone()),
            None => (Vec::new(), Vec::new()),
        };
        let exts: HashSet<String> = exts
            .iter()
            .filter_map(|e| {
                let key = e.trim_start_matches('.').to_ascii_lowercase();
                (registry.by_path(Path::new(&format!("x.{key}"))) == Some(want)).then_some(key)
            })
            .collect();
        let files: HashSet<String> = files
            .into_iter()
            .filter(|name| registry.by_path(Path::new(name)) == Some(want))
            .collect();
        Self {
            lang,
            exts: Arc::new(exts),
            files: Arc::new(files),
        }
    }

    fn allows(&self, p: &Path) -> bool {
        support_lang_from_path(p) == Some(self.lang)
            || self
                .files
                .contains(p.file_name().and_then(|n| n.to_str()).unwrap_or(""))
            || p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                self.exts.contains(e) || self.exts.iter().any(|key| key.eq_ignore_ascii_case(e))
            })
    }
}

/// Searches for structural matches of `q` under `root`,
/// resolving `q.language` against `registry`. See the module
/// docs for rule semantics, fuel and skipping - including the
/// index-path directory-symlink limitation when
/// `follow_symlinks` is set (W11 N4). The sink receives
/// matches in walk order; cancellation follows
/// `SearchCancel.tla` (no stale emission, workers joined before
/// return).
pub fn search_structural(
    index: Option<&dyn FileIndex>,
    root: &Path,
    registry: &Registry,
    q: &StructuralQuery,
    sink: &mut dyn StructuralSink,
    cancel: &CancelToken,
    workers: usize,
) -> ScodeResult<SearchReport> {
    let started = Instant::now();
    let lang = support_lang_for(registry, q.language)?;
    let spec = q.effective_spec()?;
    let compiled = Arc::new(compile_spec(&spec, lang, 0, false)?);
    if !root.exists() {
        return Err(ScodeError::new(
            ErrorCode::NotFound,
            format!("search root {} does not exist", root.display()),
        ));
    }
    let generation = cancel.generation();
    if cancel.is_cancelled() {
        cancel.acknowledge();
        return Ok(SearchReport {
            files: 0,
            matches: 0,
            truncated: false,
            cancelled: true,
            partial: false,
            binary_skipped: 0,
            elapsed: started.elapsed(),
        });
    }
    if q.max_results == 0 {
        return Ok(SearchReport {
            files: 0,
            matches: 0,
            truncated: true,
            cancelled: false,
            partial: false,
            binary_skipped: 0,
            elapsed: started.elapsed(),
        });
    }
    // Unified language filter (W9 L7): ast-grep extension table OR
    // the registry table (case-insensitive extensions, exact
    // filenames), snapshotted into owned sets so the walker
    // thread can use it without borrowing the registry.
    let lang_filter = LangFileFilter::new(registry, q.language, lang);
    let mut enumeration_partial = false;
    let index_list: Option<Vec<PathBuf>> = match index {
        Some(idx) => {
            let enumeration = index_paths(idx, root, q.follow_symlinks)?;
            enumeration_partial = enumeration.partial;
            Some(
                enumeration
                    .paths
                    .into_iter()
                    .filter(|p| lang_filter.allows(p))
                    .collect(),
            )
        }
        None => None,
    };
    let root_buf = root.to_path_buf();
    let resolved_workers = pool::resolve_workers(workers);
    let emit_counters = Arc::new(std::sync::Mutex::new(EmitCounters::default()));
    let work_rule = Arc::clone(&compiled);
    let opt_in_large = q.opt_in_large;
    let fuel = q.fuel_nodes;
    let max_per_file = q.max_results;
    let follow_symlinks = q.follow_symlinks;
    let outcome = pool::run_ordered(
        workers,
        cancel,
        move |producer: pool::Producer| {
            if let Some(paths) = index_list {
                for p in paths {
                    if !producer.send(p) {
                        return;
                    }
                }
                return;
            }
            let mut builder = ignore::WalkBuilder::new(&root_buf);
            builder
                .follow_links(follow_symlinks)
                .threads(resolved_workers)
                .hidden(true)
                .git_ignore(true)
                .git_global(true)
                .git_exclude(true)
                .ignore(true)
                .require_git(false)
                .parents(false);
            let walk = builder.build_parallel();
            let producer_base = producer.clone();
            walk.run(|| {
                let prod = producer_base.clone();
                let filter = lang_filter.clone();
                Box::new(move |entry| {
                    let Ok(dent) = entry else {
                        return ignore::WalkState::Continue;
                    };
                    let is_file = dent.file_type().is_some_and(|ft| ft.is_file())
                        || ((follow_symlinks || dent.depth() == 0)
                            && dent.file_type().is_some_and(|ft| ft.is_symlink())
                            && crate::text::is_plain_file(dent.path()));
                    if !is_file || !filter.allows(dent.path()) {
                        return ignore::WalkState::Continue;
                    }
                    if prod.send(dent.path().to_path_buf()) {
                        ignore::WalkState::Continue
                    } else {
                        ignore::WalkState::Quit
                    }
                })
            });
        },
        move |path: &PathBuf,
              token: &CancelToken,
              generation: u64|
              -> ScodeResult<Vec<StructuralMatch>> {
            search_one_file(
                path,
                lang,
                &work_rule,
                opt_in_large,
                fuel,
                max_per_file,
                token,
                generation,
            )
        },
        {
            let counters = Arc::clone(&emit_counters);
            let mut state = EmitState {
                sink,
                max_results: q.max_results,
                counters,
                cancel: cancel.clone(),
                generation,
            };
            move |path: &PathBuf, items: Vec<StructuralMatch>| state.emit_file(path, items)
        },
    );
    if let Some(e) = outcome.error {
        return Err(e);
    }
    let cancelled = !cancel.is_current(generation);
    let counters = emit_counters.lock().unwrap_or_else(|e| e.into_inner());
    let truncated = counters.truncated || sink.truncated();
    Ok(SearchReport {
        files: outcome.dispatched,
        matches: counters.emitted,
        truncated,
        cancelled,
        partial: enumeration_partial,
        binary_skipped: 0,
        elapsed: started.elapsed(),
    })
}

#[allow(clippy::too_many_arguments)]
fn search_one_file(
    path: &Path,
    lang: SupportLang,
    rule: &CompiledRule,
    opt_in_large: bool,
    fuel: u64,
    max_per_file: usize,
    cancel: &CancelToken,
    generation: u64,
) -> ScodeResult<Vec<StructuralMatch>> {
    if !cancel.is_current(generation) {
        return Ok(Vec::new());
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(Vec::new());
    };
    if !meta.is_file() {
        return Ok(Vec::new());
    }
    if !opt_in_large && meta.len() > crate::MAX_STRUCTURAL_FILE_BYTES {
        return Ok(Vec::new());
    }
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(Vec::new());
    };
    if !opt_in_large && bytes.len() as u64 > crate::MAX_STRUCTURAL_FILE_BYTES {
        return Ok(Vec::new());
    }
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return Ok(Vec::new());
    };
    search_source(
        path,
        source,
        lang,
        rule,
        fuel,
        max_per_file,
        cancel,
        generation,
    )
}

/// Searches one in-memory source slice for structural matches.
/// Validates the query against registry before matching; overlaps
/// and fuel/cancel semantics match search_structural.
pub fn search_structural_text(
    path: &Path,
    source: &str,
    registry: &Registry,
    q: &StructuralQuery,
    cancel: &CancelToken,
) -> ScodeResult<Vec<StructuralMatch>> {
    let lang = support_lang_for(registry, q.language)?;
    let spec = q.effective_spec()?;
    let compiled = compile_spec(&spec, lang, 0, false)?;
    let generation = cancel.generation();
    if cancel.is_cancelled() {
        cancel.acknowledge();
        return Ok(Vec::new());
    }
    if q.max_results == 0 {
        return Ok(Vec::new());
    }
    search_source(
        path,
        source,
        lang,
        &compiled,
        q.fuel_nodes,
        q.max_results,
        cancel,
        generation,
    )
}

#[allow(clippy::too_many_arguments)]
fn search_source(
    path: &Path,
    source: &str,
    lang: SupportLang,
    rule: &CompiledRule,
    fuel: u64,
    max_per_file: usize,
    cancel: &CancelToken,
    generation: u64,
) -> ScodeResult<Vec<StructuralMatch>> {
    let ast = lang.ast_grep(source);
    let mut mapper = crate::text::Utf16Mapper::new(source);
    let mut fuel_counter = Fuel {
        used: 0,
        limit: fuel,
        cancel,
        generation,
    };
    let mut out: Vec<StructuralMatch> = Vec::new();
    for node in ast.root().dfs() {
        let captures = match eval_rule(rule, &node, &mut fuel_counter) {
            Err(FuelAbort::Exhausted) => {
                return Err(ScodeError::new(
                    ErrorCode::Unsupported,
                    "rule too expensive",
                ));
            }
            Err(FuelAbort::Cancelled) => return Ok(out),
            Ok(None) => continue,
            Ok(Some(captures)) => captures,
        };
        let range = node.range();
        let mut to_range = |start: usize, end: usize| TextRange {
            start: mapper.utf16_at(start),
            end: mapper.utf16_at(end),
        };
        let capture_ranges: Vec<(String, TextRange)> = captures
            .iter()
            .map(|c| (c.name.clone(), to_range(c.start, c.end)))
            .collect();
        let fix_preview = rule
            .fix
            .as_ref()
            .map(|tpl| expand_fix(tpl, &captures).into_boxed_str());
        out.push(StructuralMatch {
            path: path.to_path_buf(),
            range: to_range(range.start, range.end),
            matched_text: node.text().into_owned().into_boxed_str(),
            captures: capture_ranges,
            fix_preview,
        });
        if out.len() > max_per_file {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_plan_edits_equal_diff_strs() {
        let source = "fn f() {\n    let x = 1;\n}\n";
        let path = Path::new("a.rs");
        // Utf16 range of "let x = 1;" in source: 9 + 4 .. +10.
        let m = StructuralMatch {
            path: path.to_path_buf(),
            range: TextRange { start: 13, end: 23 },
            matched_text: "let x = 1;".into(),
            captures: Vec::new(),
            fix_preview: Some("let x = 1 + 1;".into()),
        };
        let plan = build_apply_plan(path, source, &[m]).expect("plan");
        assert_eq!(
            plan.fixed_text.as_ref(),
            "fn f() {\n    let x = 1 + 1;\n}\n"
        );
        let config = scode_proto::DocumentConfig::default();
        let mut scratch = scode_doc::DiffScratch::new();
        let diff = scode_doc::diff_strs(source, &plan.fixed_text, &config, &mut scratch);
        assert_eq!(plan.utf16_edits, diff.utf16_edits);
        assert_eq!(plan.byte_edits, diff.byte_edits);
    }

    #[test]
    fn stale_match_text_conflicts() {
        let path = Path::new("a.rs");
        let m = StructuralMatch {
            path: path.to_path_buf(),
            range: TextRange { start: 0, end: 10 },
            matched_text: "let x = 1;".into(),
            captures: Vec::new(),
            fix_preview: Some("let x = 2;".into()),
        };
        let err = build_apply_plan(path, "let q = 1;\n", &[m]).expect_err("stale match");
        assert_eq!(err.code, ErrorCode::Conflict, "{err}");
    }

    #[test]
    fn overlapping_matches_conflict() {
        let source = "let x = 1;\n";
        let path = Path::new("a.rs");
        let mk = |start: u32, end: u32| StructuralMatch {
            path: path.to_path_buf(),
            range: TextRange { start, end },
            matched_text: "x".into(),
            captures: Vec::new(),
            fix_preview: Some("y".into()),
        };
        let err = build_apply_plan(path, source, &[mk(0, 5), mk(3, 8)]).expect_err("overlapping");
        assert_eq!(err.code, ErrorCode::Conflict);
    }

    #[test]
    fn lang_filter_extension_matches_case_insensitively() {
        let filter = LangFileFilter {
            lang: SupportLang::Json,
            exts: Arc::new(HashSet::from(["rs".to_string(), "json".to_string()])),
            files: Arc::new(HashSet::from(["exact.txt".to_string()])),
        };
        assert!(filter.allows(Path::new("a.rs")));
        assert!(filter.allows(Path::new("a.RS")));
        assert!(filter.allows(Path::new("a.Rs")));
        assert!(filter.allows(Path::new("a.JSON")));
        assert!(filter.allows(Path::new("exact.txt")));
        assert!(!filter.allows(Path::new("a.txt")));
        assert!(!filter.allows(Path::new("a.rs.bak")));
        assert!(!filter.allows(Path::new("noext")));
    }

    struct W34CancelStructuralSink {
        token: CancelToken,
        cancel_on: usize,
        count: usize,
        done_calls: usize,
    }

    impl StructuralSink for W34CancelStructuralSink {
        fn on_file(&mut self, _path: &Path) -> bool {
            true
        }
        fn on_match(&mut self, _m: &StructuralMatch) -> bool {
            self.count += 1;
            if self.count == self.cancel_on {
                self.token.cancel();
            }
            true
        }
        fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {
            self.done_calls += 1;
        }
    }

    #[test]
    fn w34_cancel_inside_final_on_match_suppresses_on_file_done() {
        let token = CancelToken::new();
        let mut sink = W34CancelStructuralSink {
            token: token.clone(),
            cancel_on: 2,
            count: 0,
            done_calls: 0,
        };
        let generation = token.generation();
        let mut state = EmitState {
            sink: &mut sink,
            max_results: 100,
            counters: Arc::new(std::sync::Mutex::new(EmitCounters::default())),
            cancel: token.clone(),
            generation,
        };
        let mk = |start: u32| StructuralMatch {
            path: Path::new("a.rs").to_path_buf(),
            range: TextRange {
                start,
                end: start + 1,
            },
            matched_text: "x".into(),
            captures: Vec::new(),
            fix_preview: None,
        };
        let continued = state.emit_file(Path::new("a.rs"), vec![mk(0), mk(1)]);
        assert!(!continued);
        assert_eq!(sink.count, 2);
        assert_eq!(
            sink.done_calls, 0,
            "cancel inside the final on_match must suppress on_file_done"
        );
    }
}
