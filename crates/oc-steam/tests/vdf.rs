use oc_steam::vdf::{parse, Value, MAX_NESTING_DEPTH};

#[test]
fn parses_quoted_unquoted_nested_comments_and_escapes() {
    let input = "\u{feff}// leading comment\n\
\"Root\"\n\
{\n\
\t\"quoted key\"\t\"value\" // trailing comment\n\
\tUnquotedKey\tplain-value\n\
\t\"escaped\"\t\"a\\\\b\\\"c\\nd\\te\"\n\
\t\"Nested\"\n\
\t{\n\
\t\tinner \"ok\"\n\
\t}\n\
}\n";
    let doc = parse(input).unwrap();
    let root = doc.get_block("ROOT").expect("case-insensitive root key");
    assert_eq!(root.get_str("QUOTED KEY"), Some("value"));
    assert_eq!(root.get_str("unquotedkey"), Some("plain-value"));
    assert_eq!(root.get_str("ESCAPED"), Some("a\\b\"c\nd\te"));
    assert_eq!(root.get_str("nested"), None, "block is not a string");
    let nested = root.get_block("nested").unwrap();
    assert_eq!(nested.get_str("INNER"), Some("ok"));
    assert!(matches!(root.get("Nested"), Some(Value::Block(_))));
    assert_eq!(root.entries().len(), 4);
    assert_eq!(root.entries()[0].0, "quoted key");
}

#[test]
fn parses_empty_document_and_unquoted_comment_markers_in_strings() {
    let doc = parse("  // only a comment\n").unwrap();
    assert!(doc.entries().is_empty());

    let doc = parse("\"k\" \"http://example//x\" // real comment\n").unwrap();
    assert_eq!(doc.get_str("K"), Some("http://example//x"));
}

#[test]
fn malformed_inputs_return_errors_with_positions() {
    let err = parse("\"key\" \"value").unwrap_err();
    assert_eq!((err.line, err.column), (1, 7));
    assert!(
        err.message.contains("unterminated string"),
        "{}",
        err.message
    );

    let err = parse("\"root\" {\n \"a\" \"b\"\n").unwrap_err();
    assert_eq!((err.line, err.column), (1, 8));
    assert!(
        err.message.contains("unterminated block"),
        "{}",
        err.message
    );

    let err = parse("}").unwrap_err();
    assert_eq!((err.line, err.column), (1, 1));
    assert!(err.message.contains("unexpected '}'"), "{}", err.message);

    let err = parse("\"key\"\n}").unwrap_err();
    assert_eq!((err.line, err.column), (2, 1));
    assert!(err.message.contains("expected value"), "{}", err.message);

    let err = parse("\"k\" \"a\\qb\"").unwrap_err();
    assert_eq!((err.line, err.column), (1, 7));
    assert!(err.message.contains("invalid escape"), "{}", err.message);

    let err = parse("\"root\" { \"a\" }").unwrap_err();
    assert_eq!((err.line, err.column), (1, 14));
    assert!(err.message.contains("expected value"), "{}", err.message);

    assert!(err.to_string().contains("line 1, column 14"));
}

#[test]
fn nesting_depth_is_bounded() {
    let allowed = format!(
        "{}{}",
        "\"k\" { ".repeat(MAX_NESTING_DEPTH),
        "}".repeat(MAX_NESTING_DEPTH)
    );
    assert!(parse(&allowed).is_ok());

    let too_deep = format!(
        "{}{}",
        "\"k\" { ".repeat(MAX_NESTING_DEPTH + 1),
        "}".repeat(MAX_NESTING_DEPTH + 1)
    );
    let err = parse(&too_deep).unwrap_err();
    assert!(err.message.contains("nesting depth"), "{}", err.message);
    assert!(err.line >= 1 && err.column >= 1);
}
