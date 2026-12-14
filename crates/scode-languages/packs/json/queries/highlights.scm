; Adapted from tree-sitter-json 0.24.8 queries/highlights.scm (MIT):
; object keys use @property so they map to the Attr theme kind
; (NSH Attr carries keys), everything else ships unchanged.
(pair
  key: (_) @property)

(string) @string

(number) @number

[
  (null)
  (true)
  (false)
] @constant.builtin

(escape_sequence) @escape

(comment) @comment