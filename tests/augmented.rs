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

#[test]
fn scope_cast_is_between_the_key_and_operator() {
    let source = "from as country = { is_nomadic = no }";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert!(tree.diagnostics().is_empty());
    let entry = tree.root().entries().next().unwrap();
    assert_eq!(entry.key().unwrap().syntax().text(), "from");
    let cast = entry.scope_cast().unwrap();
    assert_eq!(cast.syntax().text(), "as country");
    assert_eq!(cast.name().unwrap().text(), "country");
    assert_eq!(entry.operator().unwrap().syntax().text(), "=");
    assert_eq!(
        entry.value().unwrap().syntax().text(),
        "{ is_nomadic = no }"
    );
    assert_native(source);
}

fn assert_native(source: &str) {
    let plain = parse_syntax(source, Mode::Plain);
    assert_eq!(plain.syntax().text().to_string(), source);
    assert!(
        !plain
            .syntax()
            .descendants()
            .any(|n| matches!(n.kind(), Kind::ScopeCast | Kind::Function))
    );
}

#[test]
fn function_preserves_the_signature_and_ordinary_body() {
    let source = "scripted_effect grant_resources<country>(ENERGY: float = 100, MINERALS?: float) {
    add_resource = { energy = $ENERGY$ }
    [[MINERALS] add_resource = { minerals = $MINERALS$ } ]
}";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert!(tree.diagnostics().is_empty());
    assert!(tree.error().is_none());
    let function = tree.root().functions().next().unwrap();
    assert_eq!(function.name().unwrap().text(), "grant_resources");
    assert_eq!(function.scopes().next().unwrap().syntax().text(), "country");
    let params: Vec<_> = function.parameters().collect();
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].name().unwrap().text(), "ENERGY");
    assert_eq!(params[0].ty().unwrap().syntax().text(), "float");
    assert_eq!(params[0].default_value().unwrap().syntax().text(), "100");
    assert!(!params[0].has_question_mark());
    assert!(params[1].has_question_mark());
    let body = function.body().unwrap();
    assert_eq!(body.entries().count(), 1);
    assert_eq!(body.items().last().unwrap().kind(), Kind::Region);
    assert_native(source);
}

#[test]
fn scripted_function_forms() {
    for keyword in ["scripted_trigger", "scripted_effect"] {
        for signature in [
            "check<country>(FLAG: country_flag) { flag = $FLAG$ }",
            "empty() {}",
        ] {
            let source = format!("{keyword} {signature}");
            let tree = parse_syntax(&source, Mode::Augmented);
            assert_eq!(tree.syntax().text().to_string(), source);
            assert!(tree.diagnostics().is_empty());
            let function = tree.root().functions().next().unwrap();
            assert_eq!(function.keyword().unwrap().text(), keyword);
            assert_eq!(
                function.parameters().count(),
                usize::from(signature.starts_with("check"))
            );
            assert!(function.body().is_some());
            assert_native(&source);
        }
    }
}

#[test]
fn named_scopes_unions_and_parameter_types() {
    let source = r#"scripted_trigger test<country | planet, root: country, from: system | star>(
        A, B?, C:scope<planet>, D: trigger<planet>, E: effect<country | planet>,
        LABEL = "x, y)", # trailing comma
    ) { from as country = {} }
    scripted_effect other<root: country>() {}"#;
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert!(tree.diagnostics().is_empty(), "{:#?}", tree.syntax());
    let root = tree.root();
    let mut functions = root.functions();
    let function = functions.next().unwrap();
    let mut slots = function.scopes();
    assert!(slots.next().unwrap().name().is_none());
    assert_eq!(slots.next().unwrap().name().unwrap().text(), "root");
    assert_eq!(
        slots
            .next()
            .unwrap()
            .types()
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>(),
        ["system", "star"]
    );
    let scopes: Vec<_> = function
        .scopes()
        .map(|s| s.syntax().text().to_string())
        .collect();
    assert_eq!(
        scopes,
        ["country | planet", "root: country", "from: system | star"]
    );
    let params: Vec<_> = function.parameters().collect();
    assert_eq!(params.len(), 6);
    assert!(params[0].ty().is_none());
    assert!(params[1].has_question_mark());
    assert_eq!(
        params[4].ty().unwrap().syntax().text(),
        "effect<country | planet>"
    );
    assert_eq!(
        params[5].default_value().unwrap().syntax().text(),
        r#""x, y)""#
    );
    assert!(
        function
            .body()
            .unwrap()
            .entries()
            .next()
            .unwrap()
            .scope_cast()
            .is_some()
    );
    assert_eq!(functions.next().unwrap().scopes().count(), 1);
}

#[test]
fn native_items_keep_their_plain_trees() {
    for source in [
        "as = 1 scripted_effect = some_name scripted_trigger = {}",
        "from as country = yes",
        "name = from as country = {}",
        "name = scripted_effect check() {}",
        "list = { scripted_trigger check<country>() {} }",
        "scripted_effect count < 3",
        "scripted_trigger check() = yes",
        "scripted_trigger check()_v2 = yes",
        "scripted_trigger check(foo-bar) = yes",
    ] {
        let plain = parse_syntax(source, Mode::Plain);
        let module = parse_syntax(source, Mode::Augmented);
        assert_eq!(plain.syntax().green(), module.syntax().green(), "{source}");
        assert_eq!(plain.diagnostics(), module.diagnostics());
    }
}

#[test]
fn incomplete_forms_keep_the_next_entry() {
    for head in [
        "from as = { }",
        "scripted_trigger check()",
        "scripted_effect grant<country>(ENERGY: float",
        "scripted_effect grant(ENERGY: float { energy = $ENERGY$ }",
        "scripted_trigger check(",
    ] {
        let source = format!("{head}\nnext = yes");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert_eq!(tree.diagnostics().len(), 1, "{:#?}", tree.syntax());
        assert!(tree.error().is_none());
        let next = tree.root().entries().last().unwrap();
        assert_eq!(next.key().unwrap().syntax().text(), "next");
        if head.starts_with("from") {
            let entry = tree.root().entries().next().unwrap();
            assert!(entry.scope_cast().unwrap().name().is_none());
            assert!(matches!(entry.value(), Some(Value::Block(_))));
        }
    }
}

#[test]
fn registry_kinds_remain_markers() {
    for kind in ["scripted_trigger", "scripted_effect", "as"] {
        let source = format!("check: {kind} = {{ flag = $FLAG$ }}");
        let tree = parse_syntax(&source, Mode::Augmented);
        let entry = tree.root().entries().next().unwrap();
        assert_eq!(entry.marker().unwrap().name().unwrap().text(), kind);
        assert!(entry.scope_cast().is_none());
        assert!(tree.diagnostics().is_empty());
    }
}

#[test]
fn partial_signatures_round_trip_at_each_character() {
    let source = "scripted_trigger check<planet, from: system>(A: effect<country | planet>, B?: float = 3) { from as country = {} }";
    for (end, _) in source.char_indices() {
        let prefix = &source[..end];
        let tree = parse_syntax(prefix, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), prefix);
    }
}

#[test]
fn open_list_does_not_swallow_a_registry_entry() {
    let source = "scripted_effect grant(ENERGY: float,\nnext: technology = { cost = 1 }";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert_eq!(tree.diagnostics().len(), 1);
    let next = tree.root().entries().next().unwrap();
    assert_eq!(next.key().unwrap().syntax().text(), "next");
    assert_eq!(next.marker().unwrap().name().unwrap().text(), "technology");
}

#[test]
fn unclosed_lists_preserve_following_items_and_the_body() {
    for (prefix, rest) in [
        ("", "from as country = {}"),
        ("", "next = yes,\nafter = no"),
        ("A:", "next = yes"),
        ("A =", "next = yes"),
        ("A: float = 1", "next = yes"),
        ("A, ", "next = {}"),
    ] {
        let source = format!("scripted_trigger check({prefix}\n{rest}");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert_eq!(tree.diagnostics().len(), 1, "{source}");
        assert!(tree.error().is_none());
        let expected = parse_syntax(rest, Mode::Augmented);
        let entries = |root: pdxscript::script::syntax::Root| {
            root.entries()
                .map(|e| e.syntax().text().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(entries(tree.root()), entries(expected.root()), "{source}");
    }
    let tree = parse_syntax(
        "scripted_effect grant(ENERGY = 100 { energy = 1 }",
        Mode::Augmented,
    );
    assert_eq!(tree.diagnostics().len(), 1);
    let function = tree.root().functions().next().unwrap();
    assert_eq!(function.parameters().count(), 1);
    assert!(function.body().is_some());
}

#[test]
fn missing_cast_name_does_not_hide_a_balanced_region() {
    let source = "[[FLAG] from as = {} next = yes ]";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert_eq!(tree.diagnostics().len(), 1);
    assert_eq!(tree.diagnostics()[0].kind, Repair::MissingName);
    let region = tree.root().items().next().unwrap();
    assert_eq!(region.kind(), Kind::Region);
    assert_eq!(region.children().last().unwrap().text(), "next = yes");
}

#[test]
fn block_default_is_separate_from_the_body() {
    let source =
        "scripted_effect f(A: effect<planet> = { owner = { flag = yes } }, B?) { foo = no }";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
    assert!(tree.diagnostics().is_empty());
    let function = tree.root().functions().next().unwrap();
    assert_eq!(function.parameters().count(), 2);
    let param = function.parameters().next().unwrap();
    assert_eq!(
        param.default_value().unwrap().syntax().text(),
        "{ owner = { flag = yes } }"
    );
    assert_eq!(function.body().unwrap().syntax().text(), "{ foo = no }");
}

#[test]
fn unclosed_list_preserves_the_next_scripted_function() {
    for (prefix, declaration) in [
        ("", "scripted_trigger intact() {}"),
        (
            "A, ",
            "scripted_effect intact<country>(B: float) { value = $B$ }",
        ),
        ("A:", "scripted_trigger intact # comment\n(root: bool) {}"),
    ] {
        let source = format!("scripted_effect broken({prefix}\n{declaration}");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        let functions: Vec<_> = tree.root().functions().collect();
        assert_eq!(functions.len(), 2, "{:#?}", tree.syntax());
        assert_eq!(functions[1].syntax().text(), declaration);
        assert_eq!(tree.diagnostics().len(), 1);
        assert!(tree.error().is_none());
    }
}
