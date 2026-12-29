//! The scope of a consent receipt and its matcher: `global` (unrestricted), `workspace:<id>`
//! (the workspace the host names on every request that exercises the grant) or
//! `roots:<pattern>,…` (local documents whose path matches one pattern).
//!
//! A `roots:` pattern is a POSIX path over segments: `*` matches any run of characters inside
//! one segment, `?` exactly one character, a segment that is exactly `**` any number of segments
//! (including none). A pattern without a wildcard is a directory: it covers itself and
//! everything under it. Matching is case-sensitive. The matcher is a greedy two-cursor walk
//! over the segments of a lexically normalised path (no `..`, no `.`, no `//`): no regex, no
//! recursion, and the work is bounded by the length of the path times the length of the pattern.

use std::fmt;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Longest scope string, in bytes.
pub const MAX_SCOPE_BYTES: usize = 1024;
/// Longest workspace id, in bytes.
pub const MAX_WORKSPACE_ID_BYTES: usize = 256;
/// Longest document path the matcher looks at, in bytes; a longer one is out of scope.
pub const MAX_PATH_BYTES: usize = 4096;
/// How a scope refusal starts inside the `editor.read` error string a guest relays.
pub const REFUSAL_PREFIX: &str = "denied: scope ";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Global,
    Workspace(String),
    Roots(Vec<RootPattern>),
}

/// What a receipt's `scope` allows, parsed once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    kind: Kind,
    text: String,
}

impl Scope {
    /// Parses `""` and `global` (unrestricted), `workspace:<id>` and `roots:<pattern>,…`;
    /// anything else is `E_PARSE`.
    pub fn parse(text: &str) -> ScodeResult<Scope> {
        if text.is_empty() || text == "global" {
            return Ok(Scope {
                kind: Kind::Global,
                text: text.to_owned(),
            });
        }
        let invalid = |why: &str| {
            ScodeError::new(ErrorCode::Parse, "scope invalid")
                .with_detail(format!("{}: {why}", clip(text)))
        };
        if text.len() > MAX_SCOPE_BYTES {
            return Err(invalid("over 1024 bytes"));
        }
        if text.chars().any(char::is_control) {
            return Err(invalid("control characters"));
        }
        let kind = if let Some(id) = text.strip_prefix("workspace:") {
            if !valid_workspace_id(id) {
                return Err(invalid(
                    "workspace:<id> needs an id of 1..=256 plain characters",
                ));
            }
            Kind::Workspace(id.to_owned())
        } else if let Some(list) = text.strip_prefix("roots:") {
            let mut patterns = Vec::new();
            for raw in list.split(',') {
                patterns.push(RootPattern::parse(raw).map_err(|_| invalid("empty root"))?);
            }
            Kind::Roots(patterns)
        } else {
            return Err(invalid("not global, workspace:<id> or roots:<pattern>,…"));
        };
        Ok(Scope {
            kind,
            text: text.to_owned(),
        })
    }

    /// The scope as written.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// `global`, `workspace` or `roots`.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match &self.kind {
            Kind::Global => "global",
            Kind::Workspace(_) => "workspace",
            Kind::Roots(_) => "roots",
        }
    }

    /// Whether nothing is restricted.
    #[must_use]
    pub fn is_global(&self) -> bool {
        matches!(self.kind, Kind::Global)
    }

    /// Whether the document `uri`, pushed by `workspace_id` (`None` = unknown), may be read;
    /// otherwise the refusal the host answers.
    #[must_use]
    pub fn refusal(&self, uri: &str, workspace_id: Option<&str>) -> Option<String> {
        match &self.kind {
            Kind::Global => None,
            Kind::Workspace(id) => (workspace_id != Some(id.as_str())).then(|| {
                format!(
                    "{REFUSAL_PREFIX}{self} requires workspaceId {id}, the document carries {}",
                    workspace_id.unwrap_or("none")
                )
            }),
            Kind::Roots(patterns) => {
                let covered = local_path(uri)
                    .is_some_and(|path| patterns.iter().any(|pattern| pattern.matches(&path)));
                (!covered).then(|| format!("{REFUSAL_PREFIX}{self} does not cover {uri}"))
            }
        }
    }

    /// [`Scope::refusal`] as a decision.
    #[must_use]
    pub fn allows(&self, uri: &str, workspace_id: Option<&str>) -> bool {
        self.refusal(uri, workspace_id).is_none()
    }

    /// The workspace a `workspace:<id>` scope needs from a request that names `workspace_id`
    /// (`None` = none); `None` when every request may name anything.
    #[must_use]
    pub fn workspace_mismatch(&self, workspace_id: Option<&str>) -> Option<&str> {
        match &self.kind {
            Kind::Workspace(id) if workspace_id != Some(id.as_str()) => Some(id),
            _ => None,
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Whether `id` can name a workspace: 1..=[`MAX_WORKSPACE_ID_BYTES`] bytes, no control or
/// whitespace characters.
#[must_use]
pub fn valid_workspace_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_WORKSPACE_ID_BYTES
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The lexically normalised local path of a `file:` document uri (`file:///proj/a.rs` →
/// `/proj/a.rs`; `file://localhost/…` is the same), percent-decoded. `None` for any other
/// scheme, another authority, a path over [`MAX_PATH_BYTES`], a control character or escapes
/// that do not decode to valid UTF-8.
#[must_use]
pub fn local_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path = match rest.strip_prefix('/') {
        Some(path) => path,
        None => match rest.split_once('/') {
            Some((authority, path)) if authority.eq_ignore_ascii_case("localhost") => path,
            _ => return None,
        },
    };
    if path.len() > MAX_PATH_BYTES {
        return None;
    }
    let decoded = decode_path(path)?;
    if decoded.chars().any(char::is_control) {
        return None;
    }
    Some(normalise_path(&decoded))
}

/// Collapses `//`, drops `.` and resolves `..` lexically (a `..` above an absolute root
/// vanishes; under a relative one it stays). A leading `/` is kept, a trailing one dropped.
#[must_use]
pub fn normalise_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut kept: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => match kept.pop() {
                None if !absolute => kept.push(".."),
                _ => {}
            },
            other => kept.push(other),
        }
    }
    let mut out = String::with_capacity(path.len());
    if absolute {
        out.push('/');
    }
    for (index, segment) in kept.iter().enumerate() {
        if index > 0 {
            out.push('/');
        }
        out.push_str(segment);
    }
    out
}

fn decode_path(path: &str) -> Option<String> {
    if !path.contains('%') {
        return Some(format!("/{path}"));
    }
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 1);
    out.push(b'/');
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let (Some(high), Some(low)) = (hex(bytes.get(at + 1)), hex(bytes.get(at + 2)))
        {
            out.push(high << 4 | low);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex(byte: Option<&u8>) -> Option<u8> {
    match byte? {
        digit @ b'0'..=b'9' => Some(digit - b'0'),
        digit @ b'a'..=b'f' => Some(digit - b'a' + 10),
        digit @ b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

fn clip(text: &str) -> String {
    let mut end = text.len().min(128);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if end < text.len() {
        format!("{}…", &text[..end])
    } else {
        text.to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    AnyDepth,
    Glob(String),
}

/// One `roots:` entry, normalised and split into segments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootPattern {
    segments: Vec<Segment>,
    text: String,
}

impl RootPattern {
    /// Parses one pattern (`E_PARSE` when it normalises to nothing).
    pub fn parse(pattern: &str) -> ScodeResult<RootPattern> {
        let text = normalise_path(pattern);
        if text.is_empty() {
            return Err(ScodeError::new(ErrorCode::Parse, "root pattern is empty"));
        }
        let segments = text
            .split('/')
            .map(|segment| {
                if segment == "**" {
                    Segment::AnyDepth
                } else {
                    Segment::Glob(segment.to_owned())
                }
            })
            .collect();
        Ok(RootPattern { segments, text })
    }

    /// The normalised pattern.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the normalised absolute `path` is inside the pattern.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        if self.text == "/" {
            return path.starts_with('/');
        }
        if !self.text.contains(['*', '?']) {
            return match path.strip_prefix(&self.text) {
                Some("") => true,
                Some(rest) => rest.starts_with('/'),
                None => false,
            };
        }
        let mut pattern = self.segments.as_slice();
        let mut cursor = Cursor::new(path);
        let mut depth: Option<(&[Segment], Cursor)> = None;
        while let Some(segment) = cursor.peek() {
            match pattern.first() {
                Some(Segment::AnyDepth) => {
                    depth = Some((pattern, cursor));
                    pattern = &pattern[1..];
                }
                Some(Segment::Glob(glob)) if glob_match(glob, segment) => {
                    cursor.pop();
                    pattern = &pattern[1..];
                }
                _ => match depth {
                    Some((at_depth, mut since)) => {
                        since.pop();
                        cursor = since;
                        pattern = at_depth;
                    }
                    None => return false,
                },
            }
        }
        pattern
            .iter()
            .all(|segment| matches!(segment, Segment::AnyDepth))
    }
}

impl fmt::Display for RootPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[derive(Clone, Copy)]
struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    // why: `str::split('/')` yields two empty segments for the root "/", and the pattern was split that way.
    fn new(path: &'a str) -> Cursor<'a> {
        Cursor {
            rest: if path == "/" { "//" } else { path },
        }
    }

    fn peek(&self) -> Option<&'a str> {
        (!self.rest.is_empty()).then(|| {
            self.rest
                .split_once('/')
                .map_or(self.rest, |(head, _)| head)
        })
    }

    fn pop(&mut self) {
        self.rest = self.rest.split_once('/').map_or("", |(_, tail)| tail);
    }
}

fn glob_match(glob: &str, text: &str) -> bool {
    let mut pattern = glob;
    let mut input = text;
    let mut star: Option<(&str, &str)> = None;
    while let Some(c) = input.chars().next() {
        match pattern.chars().next() {
            Some('*') => {
                star = Some((&pattern[1..], input));
                pattern = &pattern[1..];
            }
            Some(p) if p == '?' || p == c => {
                input = &input[c.len_utf8()..];
                pattern = &pattern[p.len_utf8()..];
            }
            _ => match star {
                Some((after, at)) => {
                    let mut next = at;
                    next = &next[next.chars().next().map_or(0, char::len_utf8)..];
                    star = Some((after, next));
                    input = next;
                    pattern = after;
                }
                None => return false,
            },
        }
    }
    pattern.chars().all(|p| p == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_the_three_kinds_and_refuses_the_rest() {
        for text in ["", "global"] {
            let scope = Scope::parse(text).unwrap();
            assert!(scope.is_global());
            assert_eq!(scope.kind(), "global");
            assert_eq!(scope.text(), text);
            assert_eq!(scope.to_string(), text);
            assert_eq!(scope.workspace_mismatch(None), None);
            assert!(scope.allows("file:///x", Some("anything")));
        }
        let scope = Scope::parse("workspace:w1").unwrap();
        assert_eq!(scope.kind(), "workspace");
        assert_eq!(scope.workspace_mismatch(None), Some("w1"));
        assert_eq!(scope.workspace_mismatch(Some("w2")), Some("w1"));
        assert_eq!(scope.workspace_mismatch(Some("w1")), None);
        assert!(scope.allows("untitled:U1", Some("w1")));
        assert!(!scope.allows("untitled:U1", None));
        assert_eq!(
            scope.refusal("untitled:U1", None).unwrap(),
            "denied: scope workspace:w1 requires workspaceId w1, the document carries none"
        );
        assert_eq!(
            scope.refusal("untitled:U1", Some("w2")).unwrap(),
            "denied: scope workspace:w1 requires workspaceId w1, the document carries w2"
        );
        assert_eq!(
            Scope::parse("workspace:/home/me/proj")
                .unwrap()
                .workspace_mismatch(None),
            Some("/home/me/proj")
        );
        let roots = Scope::parse("roots:/proj/**,/elsewhere").unwrap();
        assert_eq!(roots.kind(), "roots");
        assert_eq!(roots.workspace_mismatch(None), None);
        assert!(roots.allows("file:///proj/a.rs", None));
        assert!(roots.allows("file:///elsewhere/x", None));
        assert!(!roots.allows("file:///projx", None));
        assert_eq!(
            roots.refusal("file:///projx", None).unwrap(),
            "denied: scope roots:/proj/**,/elsewhere does not cover file:///projx"
        );
        let long = format!("roots:/{}", "a".repeat(MAX_SCOPE_BYTES));
        for text in [
            "Global",
            "global ",
            "global:x",
            "workspace:",
            "workspace: ",
            "workspace:a b",
            "workspace:a\nb",
            "roots:",
            "roots:,",
            "roots:/a,",
            "roots:/a,,b",
            "bogus",
            long.as_str(),
        ] {
            let error = Scope::parse(text).unwrap_err();
            assert_eq!(error.code, ErrorCode::Parse, "{text:?}");
            assert_eq!(error.message, "scope invalid", "{text:?}");
            assert!(error.detail.is_some(), "{text:?}");
        }
    }

    #[test]
    fn local_path_strips_the_scheme_decodes_and_normalises() {
        for (uri, path) in [
            ("file:///proj/a.rs", "/proj/a.rs"),
            ("file://localhost/proj/a.rs", "/proj/a.rs"),
            ("file://LOCALHOST/proj/a.rs", "/proj/a.rs"),
            ("file:///proj//a.rs", "/proj/a.rs"),
            ("file:///proj/./a.rs", "/proj/a.rs"),
            ("file:///proj/src/../a.rs", "/proj/a.rs"),
            ("file:///proj/../../etc/passwd", "/etc/passwd"),
            ("file:///proj/%2e%2e/etc/passwd", "/etc/passwd"),
            ("file:///proj/a%20b.rs", "/proj/a b.rs"),
            ("file:///proj/a%zz.rs", "/proj/a%zz.rs"),
            ("file:///proj/%C3%A9.rs", "/proj/é.rs"),
            ("file:///proj/", "/proj"),
            ("file:////proj/a.rs", "/proj/a.rs"),
        ] {
            assert_eq!(local_path(uri).as_deref(), Some(path), "{uri}");
        }
        for uri in [
            "untitled:Untitled-1",
            "https://example.com/a.rs",
            "/proj/a.rs",
            "proj/a.rs",
            "FILE:///proj/a.rs",
            "file://server/share/a.rs",
            "file:///proj/%ff.rs",
            "file:///proj/a%00b.rs",
            "file:///proj/a\nb.rs",
        ] {
            assert_eq!(local_path(uri), None, "{uri}");
        }
        assert_eq!(
            local_path(&format!("file:///{}", "a".repeat(MAX_PATH_BYTES + 1))),
            None
        );
        assert_eq!(
            local_path(&format!("file:///{}", "a".repeat(MAX_PATH_BYTES))),
            Some(format!("/{}", "a".repeat(MAX_PATH_BYTES)))
        );
    }

    #[test]
    fn normalise_is_lexical() {
        for (input, output) in [
            ("", ""),
            ("/", "/"),
            ("//", "/"),
            ("/a/", "/a"),
            ("a//b", "a/b"),
            ("./a", "a"),
            (".", ""),
            ("a/./b", "a/b"),
            ("a/../b", "b"),
            ("/../a", "/a"),
            ("../a", "../a"),
            ("a/../../b", "../b"),
            ("/..", "/"),
            ("a/..", ""),
            ("/a/../..", "/"),
            ("..", ".."),
        ] {
            assert_eq!(normalise_path(input), output, "{input:?}");
        }
    }

    #[test]
    fn star_stays_inside_a_segment_and_double_star_crosses() {
        let pattern = |text: &str| RootPattern::parse(text).unwrap();
        assert_eq!(pattern("/p//x/./y").text(), "/p/x/y");
        assert!(pattern("/proj/*").matches("/proj/a.rs"));
        assert!(pattern("/proj/*").matches("/proj/.rs"));
        assert!(!pattern("/proj/*").matches("/proj/src/a.rs"));
        assert!(!pattern("/proj/*").matches("/proj"));
        assert!(pattern("/proj/**").matches("/proj/src/a.rs"));
        assert!(pattern("/proj/**").matches("/proj"));
        assert!(pattern("/proj/**").matches("/proj/a/b/c.rs"));
        assert!(!pattern("/proj/**").matches("/project/a.rs"));
        assert!(pattern("/**/a.rs").matches("/a.rs"));
        assert!(pattern("/**/a.rs").matches("/x/y/a.rs"));
        assert!(!pattern("/**/a.rs").matches("/x/y/b.rs"));
        assert!(pattern("/a/**/b/**/c").matches("/a/b/c"));
        assert!(pattern("/a/**/b/**/c").matches("/a/x/b/y/c"));
        assert!(pattern("/a/**/b/**/c").matches("/a/b/x/c"));
        assert!(!pattern("/a/**/b/**/c").matches("/a/x/c"));
        assert!(!pattern("/a/**/b/**/c").matches("/a/b/x"));
        assert!(pattern("/a/**/**/b").matches("/a/x/y/b"));
        assert!(pattern("/proj/**/**/*.rs").matches("/proj/x/y.rs"));
        assert!(!pattern("/proj/**/**/*.rs").matches("/proj/x/y/b.txt"));
        assert!(!pattern("/proj/**/**/*.rs").matches("/x/y/b.rs"));
        assert!(pattern("proj/**").matches("proj/a"));
        assert!(!pattern("proj/**").matches("/proj/a"));
        assert!(pattern("/p*/src/*.rs").matches("/project/src/main.rs"));
        assert!(!pattern("/p*/src/*.rs").matches("/proj/lib/main.rs"));
        assert!(
            pattern("/proj/**.rs").matches("/proj/a.rs"),
            "** glued to other characters is a run of * inside the segment"
        );
        assert!(!pattern("/proj/**.rs").matches("/proj/src/a.rs"));
        assert!(
            !pattern("/proj/a*b").matches("/proj/a/b"),
            "* stays inside the segment"
        );
    }

    #[test]
    fn question_mark_is_exactly_one_character() {
        let pattern = |text: &str| RootPattern::parse(text).unwrap();
        assert!(pattern("/proj/a?.rs").matches("/proj/ab.rs"));
        assert!(!pattern("/proj/a?.rs").matches("/proj/a.rs"));
        assert!(!pattern("/proj/a?.rs").matches("/proj/abc.rs"));
        assert!(pattern("/proj/??").matches("/proj/éa"));
        assert!(!pattern("/proj/??").matches("/proj/é"));
        assert!(pattern("/proj/?").matches("/proj/é"));
        assert!(!pattern("/proj/?").matches("/proj/ab"));
        assert!(!pattern("/proj/a?b").matches("/proj/a/b"));
    }

    #[test]
    fn directory_pattern_covers_itself_and_everything_under_it() {
        let pattern = |text: &str| RootPattern::parse(text).unwrap();
        assert!(pattern("/proj").matches("/proj"));
        assert!(pattern("/proj").matches("/proj/a.rs"));
        assert!(pattern("/proj").matches("/proj/src/deep/x.rs"));
        assert!(!pattern("/proj").matches("/project/x.rs"));
        assert!(!pattern("/proj").matches("/projx"));
        assert!(!pattern("/proj/a").matches("/proj"));
        assert!(pattern("/").matches("/anything"));
        assert!(pattern("/").matches("/"));
        assert!(
            pattern("/*").matches("/"),
            "the root has two empty segments, as `split('/')` sees it"
        );
        assert!(pattern("/**").matches("/"));
        assert!(!pattern("*").matches("/"));
        assert!(!pattern("/a").matches("/"));
        assert!(pattern("//proj//").text() == "/proj" && pattern("//proj//").matches("/proj/x"));
        for scope in ["roots:/proj,/elsewhere/**", "roots:/elsewhere/**,/proj"] {
            assert!(
                Scope::parse(scope)
                    .unwrap()
                    .allows("file:///proj/a.rs", None),
                "{scope}"
            );
        }
    }

    #[test]
    fn matching_is_case_sensitive() {
        let scope = Scope::parse("roots:/Proj/**").unwrap();
        assert!(scope.allows("file:///Proj/a.rs", None));
        assert!(!scope.allows("file:///proj/a.rs", None));
    }

    #[test]
    fn adversarial_patterns_finish() {
        let path = format!("/{}", "a/".repeat(1500));
        let pattern = RootPattern::parse(&format!("/{}", "**/a/".repeat(200))).unwrap();
        assert!(pattern.matches(&path));
        let pattern = RootPattern::parse(&format!("/{}", vec!["*a*b"; 200].join("/"))).unwrap();
        assert!(!pattern.matches(&path));
        let path = format!("/p/{}", "a".repeat(4000));
        let pattern = RootPattern::parse(&format!("/p/{}", "*aaaaab".repeat(145))).unwrap();
        assert!(!pattern.matches(&path));
    }
}
