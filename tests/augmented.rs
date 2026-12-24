use pdxscript::script::{
    Mode, Repair, parse_syntax,
    syntax::{Kind, Value},
};

#[test]
fn marker_is_a_direct_child_only_in_augmented_mode() {
    let source = "tech_resonance: technology = {\n    cost = 2000\n    tier = 1\n}";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert!(tree.diagnostics().is_empty());
    assert!(tree.error().is_none());
    let entry = tree.root().entries().next().unwrap();
    assert_eq!(entry.key().unwrap().syntax().text(), "tech_resonance");
    let marker = entry.marker().unwrap();
    assert_eq!(marker.syntax().text(), ": technology");
    assert_eq!(marker.name().unwrap().text(), "technology");
    assert_eq!(entry.operator().unwrap().syntax().text(), "=");
    let Value::Block(block) = entry.value().unwrap() else {
        panic!()
    };
    assert_eq!(block.entries().count(), 2);
    assert!(tree.to_document("module.pdx").is_err());

    let plain = parse_syntax(source, Mode::Plain);
    assert_eq!(
        plain.root().items().next().unwrap().text(),
        "tech_resonance:"
    );
    let entry = plain.root().entries().next().unwrap();
    assert_eq!(entry.key().unwrap().syntax().text(), "technology");
    assert!(entry.marker().is_none());
}

#[test]
fn native_colons_and_pending_values_keep_their_meaning() {
    let source = "save_event_target_as = event_target:probe\nevent_target:probe = { set_planet_flag = surveyed }\nname = token: tier = 2";
    for mode in [Mode::Plain, Mode::Augmented] {
        let tree = parse_syntax(source, mode);
        assert!(tree.diagnostics().is_empty());
        let entries: Vec<_> = tree.root().entries().collect();
        assert_eq!(entries.len(), 4);
        assert!(entries.iter().all(|e| e.marker().is_none()));
        assert_eq!(
            entries[0].value().unwrap().syntax().text(),
            "event_target:probe"
        );
        assert_eq!(
            entries[1].key().unwrap().syntax().text(),
            "event_target:probe"
        );
        assert_eq!(entries[2].value().unwrap().syntax().text(), "token:");
        assert_eq!(entries[3].key().unwrap().syntax().text(), "tier");
    }
}

#[test]
fn only_a_separated_kind_after_a_single_attached_colon_matches() {
    let source =
        "a:kind = 1 b:: kind = 2 c:kind:; # comment\n unknown = yes d:kind=3 e:=4 f: kind != 5";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert!(tree.diagnostics().is_empty());
    let markers: Vec<_> = tree.root().entries().filter_map(|e| e.marker()).collect();
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].syntax().text(), ":; # comment\n unknown");
    assert_eq!(markers[0].name().unwrap().text(), "unknown");
}

#[test]
fn incomplete_markers_keep_the_block_and_next_entry() {
    for (head, repair, highlight, missing) in [
        ("tech_x: =", Repair::MissingName, ":", Kind::MissingName),
        (
            "tech_x: technology",
            Repair::OperatorLessEntry,
            "technology",
            Kind::MissingOperator,
        ),
    ] {
        let source = format!("{head} {{ }}\nnext: technology = {{ }}");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert!(tree.error().is_none());
        let [diagnostic] = tree.diagnostics() else {
            panic!()
        };
        assert_eq!(diagnostic.kind, repair);
        assert_eq!(&source[diagnostic.span.clone()], highlight);
        let entries: Vec<_> = tree.root().entries().collect();
        assert_eq!(entries.len(), 2);
        let first = &entries[0];
        assert_eq!(
            first.marker().unwrap().name().is_none(),
            missing == Kind::MissingName
        );
        assert_eq!(first.operator().is_none(), missing == Kind::MissingOperator);
        assert!(
            first
                .syntax()
                .descendants()
                .any(|n| n.kind() == missing && n.text_range().is_empty())
        );
        assert!(matches!(first.value(), Some(Value::Block(_))));
        assert_eq!(entries[1].key().unwrap().syntax().text(), "next");
    }
}
