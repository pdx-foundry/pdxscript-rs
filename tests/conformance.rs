#[path = "../tools/normalized.rs"]
mod normalized;
use pdxscript::script::*;
use serde_json::{Value, json};
#[test]
fn pinned_typescript_grammar_claims() {
    let fixture: Value = serde_json::from_str(include_str!("typescript-fixtures.json")).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 98);
    for case in cases {
        let source = case["source"].as_str().unwrap();
        let file = case["file"].as_str().unwrap();
        let tree = parse_syntax(source, Mode::Plain);
        assert_eq!(
            tree.syntax().text().to_string().as_bytes(),
            source.as_bytes(),
            "{file}"
        );
        let document = parse(source, file);
        assert_eq!(tree.to_document(file), document, "{file}");
        let actual = match document {
            Ok(doc) => normalized::response(&doc).unwrap(),
            Err(e) => json!({"error":true,"line":e.span.line}),
        };
        assert_eq!(actual, case["expected"], "{file}: {source}");
    }
}
