use pdxscript::{
    ErrorKind, MAX_NESTING_DEPTH,
    script::{
        Mode, Repair, parse_syntax,
        syntax::{Kind, Value},
    },
};
use proptest::prelude::*;

fn check_bytes(source: &str) {
    let tree = parse_syntax(source, Mode::Plain);
    let root = tree.syntax();
    assert_eq!(root.text().to_string().as_bytes(), source.as_bytes());
    let mut offset = 0;
    for leaf in root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        let range = leaf.text_range();
        assert!(!range.is_empty());
        assert_eq!(usize::from(range.start()), offset);
        let end = usize::from(range.end());
        assert_eq!(leaf.text(), &source[offset..end]);
        offset = end;
    }
    assert_eq!(offset, source.len());
}

proptest! {
    #[test]
    fn all_utf8_round_trips(source in any::<String>()){
        check_bytes(&source);
    }
}

#[test]
fn trivia_and_typed_ranges() {
    let source = "\u{feff}# α\r\n\n; \"é\" # key\n != rgb { x=1 x=2\n{ } } # end";
    check_bytes(source);
    let tree = parse_syntax(source, Mode::Plain);
    let leaves: Vec<_> = tree
        .syntax()
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .map(|t| (t.kind(), t.text().to_owned()))
        .collect();
    assert_eq!(
        &leaves[..4],
        &[
            (Kind::Bom, "\u{feff}".into()),
            (Kind::Comment, "# α".into()),
            (Kind::Whitespace, "\r\n\n".into()),
            (Kind::Semicolon, ";".into())
        ]
    );
    let entry = tree.root().entries().next().unwrap();
    let slice =
        |range: rowan::TextRange| &source[usize::from(range.start())..usize::from(range.end())];
    assert_eq!(
        slice(entry.syntax().text_range()),
        "\"é\" # key\n != rgb { x=1 x=2\n{ } }"
    );
    assert_eq!(slice(entry.key().unwrap().syntax().text_range()), "\"é\"");
    assert_eq!(slice(entry.operator().unwrap().syntax().text_range()), "!=");
    let Value::HeadedBlock(value) = entry.value().unwrap() else {
        panic!()
    };
    assert_eq!(slice(value.header().unwrap().syntax().text_range()), "rgb");
    let block = value.block().unwrap();
    assert_eq!(slice(block.syntax().text_range()), "{ x=1 x=2\n{ } }");
    assert_eq!(block.items().count(), 3);
    assert_eq!(
        block
            .entries()
            .map(|e| e.value().unwrap().syntax().text().to_string())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
}

#[test]
fn native_forms_and_region_rollback() {
    let source = "tech_x: technology = { event_target:probe = $AMOUNT$ } [[P] a = @[ 1 ] ] [[!X] } # raw\n ]";
    check_bytes(source);
    let tree = parse_syntax(source, Mode::Plain);
    assert!(tree.diagnostics().is_empty());
    assert_eq!(
        tree.root().items().map(|n| n.kind()).collect::<Vec<_>>(),
        [Kind::Scalar, Kind::Entry, Kind::Region, Kind::RawRegion]
    );
    assert_eq!(
        tree.syntax()
            .last_child()
            .unwrap()
            .first_token()
            .unwrap()
            .next_token()
            .unwrap()
            .text(),
        " } # raw\n "
    );
}

#[test]
fn depth_boundary_and_fatal_errors() {
    let source = format!(
        "{}{}",
        "a=rgb {".repeat(MAX_NESTING_DEPTH),
        "}".repeat(MAX_NESTING_DEPTH)
    );
    check_bytes(&source);
    assert!(parse_syntax(&source, Mode::Plain).to_tape("test").is_ok());
    let deep = format!("{{{source}}}");
    check_bytes(&deep);
    assert_eq!(
        parse_syntax(&deep, Mode::Plain).error().unwrap().kind,
        ErrorKind::NestingLimit
    );
    for source in ["x =", "a = \"open", "[[P] !", "a ?= 1"] {
        check_bytes(source);
        let tree = parse_syntax(source, Mode::Plain);
        assert!(tree.error().is_some());
        assert!(tree.syntax().children().any(|n| n.kind() == Kind::Error));
        assert!(tree.to_document("test").is_err());
    }
}

fn diagnostics(source: &str) -> Vec<(Repair, &str)> {
    check_bytes(source);
    parse_syntax(source, Mode::Plain)
        .diagnostics()
        .iter()
        .map(|d| (d.kind, &source[d.span.clone()]))
        .collect()
}

#[test]
fn missing_value_keeps_the_next_entry_in_the_block() {
    let source = "tech_probe = {\n    cost =\n    tier = 2 # keep\n}";
    assert_eq!(diagnostics(source), [(Repair::MissingValue, "cost =")]);
    let tree = parse_syntax(source, Mode::Plain);
    let entry = tree.root().entries().next().unwrap();
    let Value::Block(block) = entry.value().unwrap() else {
        panic!()
    };
    let items: Vec<_> = block
        .syntax()
        .children()
        .map(|n| (n.kind(), n.text().to_string()))
        .collect();
    assert_eq!(
        items,
        [
            (Kind::Error, "cost =".into()),
            (Kind::Entry, "tier = 2".into())
        ]
    );
}

#[test]
fn only_an_unclosed_block_can_end_before_an_aligned_sibling() {
    let source = "tech_a = {\n    cost = 2000\n    # missing brace\ntech_b = { tier = 1 }";
    assert_eq!(
        diagnostics(source),
        [(Repair::MissingClosingBrace, "tech_a")]
    );
    let tree = parse_syntax(source, Mode::Plain);
    let entries: Vec<_> = tree.root().entries().collect();
    assert_eq!(entries.len(), 2);
    let missing = entries[0]
        .syntax()
        .descendants()
        .find(|n| n.kind() == Kind::MissingRBrace)
        .unwrap();
    assert_eq!(
        missing.text_range().start(),
        entries[1].syntax().text_range().start()
    );
    assert_eq!(
        entries[1].syntax().text().to_string(),
        "tech_b = { tier = 1 }"
    );
    assert_eq!(tree.to_document("test").unwrap().items.len(), 2);
    let balanced = format!("{source}\n}}");
    assert!(diagnostics(&balanced).is_empty());
    assert_eq!(
        parse_syntax(&balanced, Mode::Plain)
            .root()
            .entries()
            .count(),
        1
    );
}

#[test]
fn stray_brace_and_open_quote_are_separate_errors() {
    let source = "tech_a = { cost = 2000 } }\nname = \"unfinished text";
    assert_eq!(
        diagnostics(source),
        [
            (Repair::StrayClosingBrace, "}"),
            (Repair::UnterminatedString, "name = \"unfinished text")
        ]
    );
    let tree = parse_syntax(source, Mode::Plain);
    assert_eq!(
        tree.syntax()
            .children()
            .map(|n| n.kind())
            .collect::<Vec<_>>(),
        [Kind::Entry, Kind::Error, Kind::Error]
    );
}

#[test]
fn failed_region_and_bad_tokens_do_not_hide_later_entries() {
    let source = "[[P] a = ] ! ] name = \"é\nnext = yes";
    assert_eq!(
        diagnostics(source),
        [
            (Repair::InvalidToken, "!"),
            (Repair::UnexpectedToken, "]"),
            (Repair::UnterminatedString, "name = \"é")
        ]
    );
    let tree = parse_syntax(source, Mode::Plain);
    assert_eq!(tree.syntax().first_child().unwrap().kind(), Kind::RawRegion);
    assert_eq!(
        tree.root()
            .entries()
            .next()
            .unwrap()
            .syntax()
            .text()
            .to_string(),
        "next = yes"
    );
}

proptest! {
    #[test]
    fn mixed_recovery_round_trips(source in r#"([αéa-z]|[ !=?;\n{}\[\]@#"]){0,100}"#) {
        check_bytes(&source);
    }
}
