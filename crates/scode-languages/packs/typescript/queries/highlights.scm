(type_identifier) @type
(predefined_type) @type.builtin
((identifier) @type
 (#match? @type "^[A-Z]"))
(required_parameter (identifier) @variable.parameter)
(optional_parameter (identifier) @variable.parameter)
(type_arguments "<" @punctuation.bracket ">" @punctuation.bracket)
(comment) @comment
(string) @string
(template_string) @string
(regex) @string.regexp
(number) @number
[
  (true) (false) (null) (undefined)
] @constant.builtin
[
  "abstract" "declare" "enum" "export" "implements" "interface" "keyof"
  "namespace" "private" "protected" "public" "type" "readonly" "override"
  "satisfies" "const" "let" "var" "function" "return" "class" "extends"
  "new" "if" "else" "for" "while" "do" "switch" "case" "break"
  "continue" "try" "catch" "finally" "throw" "import" "from" "default"
  "async" "await" "yield" "typeof" "instanceof" "in" "of"
  "static" "as" "delete" "void"
] @keyword
(function_declaration (identifier) @function)
(generator_function_declaration (identifier) @function)
(method_definition (property_identifier) @function)
(class_declaration (type_identifier) @type)
(interface_declaration (type_identifier) @type)
(enum_declaration (identifier) @type)
(type_alias_declaration (type_identifier) @type)
(call_expression (identifier) @function)
(call_expression (member_expression (property_identifier) @function))
(property_identifier) @property
(this) @variable.language
(super) @variable.language
