use pdxscript::script::{
    Mode, parse_syntax,
    syntax::{Kind, SyntaxNode, Value},
};

use proptest::prelude::*;

const EXAMPLE: &str = r#"macro! study($tech) {
    trigger = { NOT = { has_technology = $tech } }
    give_tech_option_or_progress_effect = { TECH = $tech }
}

option = { name = "Trace the signal." study! = tech_space_science_2 }

if! $config.debug { log = "Echo detected" }

for! $tech in { tech_space_science_1 tech_automated_exploration } {
    option = { name = "Study." study! = $tech }
}
"#;

fn parse(source: &str) -> SyntaxNode {
    let tree = parse_syntax(source, Mode::Augmented);
    let root = tree.syntax();
    assert_eq!(root.text().to_string(), source);
    assert!(tree.error().is_none(), "{:?}\n{root:#?}", tree.error());
    assert!(
        tree.diagnostics().is_empty(),
        "{:?}\n{root:#?}",
        tree.diagnostics()
    );
    root
}

fn texts(root: &SyntaxNode, kind: Kind) -> Vec<String> {
    root.descendants()
        .filter(|n| n.kind() == kind)
        .map(|n| n.text().to_string())
        .collect()
}

fn kinds(root: &SyntaxNode) -> Vec<Kind> {
    root.children().map(|n| n.kind()).collect()
}

#[test]
fn module_and_plain_game_script() {
    use Kind::*;
    let root = parse(EXAMPLE);
    assert_eq!(kinds(&root), [Macro, Entry, Conditional, Loop]);
    assert_eq!(
        texts(&root, MacroCall),
        ["study! = tech_space_science_2", "study! = $tech"]
    );
    assert_eq!(
        texts(&root, Reference),
        ["$tech", "$tech", "$config.debug", "$tech"]
    );
    let plain = parse_syntax(EXAMPLE, Mode::Plain);
    assert_eq!(plain.syntax().text().to_string(), EXAMPLE);
    assert_eq!(
        kinds(&plain.syntax()),
        [
            Scalar, Error, Entry, Entry, Scalar, Error, Entry, Scalar, Error, Scalar, Entry, Block
        ]
    );
    assert_eq!(
        plain
            .diagnostics()
            .iter()
            .map(|d| d.span.start)
            .collect::<Vec<_>>(),
        [5, 7, 178, 180, 208, 210, 254, 262, 355, 357]
    );
}

#[test]
fn declarations_and_native_literals() {
    use Kind::*;
    let root = parse(
        r#"pub macro! study($tech, $tier = 2, $flag = $config.debug, $options = { x = yes },) {
        has_country_flag = $FLAG$ TECH = $tech text = "Level $level"
        other = "$tech_space_science_1$" amount = @[ 2 + 3 ]
    }
    macro! noop() {}
    macro = yes for = 1 gift = no if = 1 a != 3"#,
    );
    assert_eq!(
        kinds(&root),
        [Macro, Macro, Entry, Entry, Entry, Entry, Entry]
    );
    assert_eq!(kinds(&root.first_child().unwrap()), [ParameterList, Block]);
    assert_eq!(
        texts(&root, MacroParameter),
        [
            "$tech",
            "$tier = 2",
            "$flag = $config.debug",
            "$options = { x = yes }"
        ]
    );
    let body = root.first_child().unwrap().last_child().unwrap();
    assert_eq!(texts(&body, Reference), ["$tech"]);
    assert_eq!(
        texts(&body, Scalar),
        [
            "has_country_flag",
            "$FLAG$",
            "TECH",
            "text",
            r#""Level $level""#,
            "other",
            r#""$tech_space_science_1$""#,
            "amount",
            "@[ 2 + 3 ]"
        ]
    );
}

#[test]
fn calls_and_markers() {
    use Kind::*;
    let root = parse(
        "tech_resonance: technology = { }
tech_resonance: study! = 2000
$choice.id: a::b::c! = { name = $choice.name more = { if! yes { foo } } }
apply! = @[ 2 + 3 ] apply! = (1 == $x) apply! = {}",
    );
    assert_eq!(
        kinds(&root),
        [Entry, MacroCall, MacroCall, MacroCall, MacroCall, MacroCall]
    );
    assert_eq!(texts(&root, RegistryMarker), [": technology"]);
    assert_eq!(texts(&root, Label), ["tech_resonance", "$choice.id"]);
    assert_eq!(
        texts(&root, Path),
        ["study", "a::b::c", "apply", "apply", "apply"]
    );
    assert_eq!(
        texts(&root, Arguments),
        ["{ name = $choice.name more = { if! yes { foo } } }", "{}"]
    );
    assert_eq!(texts(&root, Parenthesized), ["(1 == $x)"]);
}

#[test]
fn operators_group_by_precedence() {
    use Kind::*;
    let root = parse("if! $a == 1 || $b && !$c { } else_if! !($x!=2) { } else! { }");
    let conditional = root.first_child().unwrap();
    assert_eq!(kinds(&conditional), [BinaryExpression, Block, ElseIf, Else]);
    assert_eq!(
        texts(&root, BinaryExpression),
        ["$a == 1 || $b && !$c", "$a == 1", "$b && !$c", "$x!=2"]
    );
    assert_eq!(texts(&root, UnaryExpression), ["!$c", "!($x!=2)"]);
    for op in ["==", "!=", "<", "<=", ">", ">="] {
        let text = format!("if! $a{op}2&&$b||no {{}}");
        let root = parse(&text);
        assert_eq!(
            texts(&root, BinaryExpression).last().unwrap(),
            &format!("$a{op}2")
        );
    }
    let tree = parse_syntax("x = ($a == 1) y = $a.b", Mode::Augmented);
    let root = tree.root();
    let mut entries = root.entries();
    assert!(matches!(
        entries.next().unwrap().value(),
        Some(Value::Parenthesized(_))
    ));
    assert!(matches!(
        entries.next().unwrap().value(),
        Some(Value::Reference(_))
    ));
}

#[test]
fn loops_and_list_items() {
    use Kind::*;
    let root = parse(
        "list = { first if! yes { x } for! $n in 1..5 { $n } study! = 1 }
    for! _ in 1..=$config.levels { break! }
    for! $key, $item in $options { continue! }
    for! _, $x in { a = 1 b = 2 } { if! $x { break! } }",
    );
    let list = root.first_child().unwrap().last_child().unwrap();
    assert_eq!(kinds(&list), [Scalar, Conditional, Loop, MacroCall]);
    assert_eq!(
        texts(&root, Binding),
        ["$n", "_", "$key", "$item", "_", "$x"]
    );
    assert_eq!(texts(&root, Range), ["1..5", "1..=$config.levels"]);
    let bounds = parse("for! $i in $config.first..$config.last { }");
    assert_eq!(texts(&bounds, Reference), ["$config.first", "$config.last"]);
    let mut ranges = root.descendants().filter(|n| n.kind() == Range);
    assert_eq!(kinds(&ranges.next().unwrap()), [Scalar, Scalar]);
    assert_eq!(kinds(&ranges.next().unwrap()), [Scalar, Reference]);
    assert_eq!(texts(&root, Collection), ["{ a = 1 b = 2 }"]);
    assert_eq!(texts(&root, Break), ["break!", "break!"]);
    assert_eq!(texts(&root, Continue), ["continue!"]);
}

#[test]
fn comments_between_tokens_and_partial_edits() {
    let source = "pub macro ! f ( $ a = ( $ x . y >= 1 ) , ) { $ a : m :: f ! = { a = $ x } }
    if ! $ a && ! ( 2 < 1 ) { } else_if ! yes { } else ! { }
    for ! $ x , _ in 1 ..= $ config . levels { break ! }"
        .replace(' ', " # note\n");
    let root = parse(&source);
    assert_eq!(kinds(&root), [Kind::Macro, Kind::Conditional, Kind::Loop]);
    for text in [EXAMPLE, &source] {
        for (i, _) in text.char_indices() {
            let prefix = &text[..i];
            let tree = parse_syntax(prefix, Mode::Augmented);
            assert_eq!(tree.syntax().text().to_string(), prefix);
        }
    }
}

#[test]
fn recovery_keeps_next_entry() {
    for head in [
        "macro! study($tech",
        "macro! study($tech = ",
        "if!",
        "if! {}",
        "if! $x &&",
        "for! $n in",
        "study! =",
        "if! yes {} else_if!",
    ] {
        let source = format!("{head}\ntier = 2");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert!(!tree.diagnostics().is_empty(), "{source}");
        assert!(!texts(&tree.syntax(), Kind::Error).is_empty());
        assert_eq!(
            tree.syntax().last_child().unwrap().text(),
            "tier = 2",
            "{:#?}",
            tree.syntax()
        );
    }
    for source in [
        "x = { macro! bad() {} }",
        "f! = { if! $x { a = 1 } }",
        "cost = if! $x {}",
        "f! = { bare }",
    ] {
        let tree = parse_syntax(source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert!(!tree.diagnostics().is_empty(), "{source}");
    }
}

proptest! {
    #[test]
    fn augmented_edits_roundtrip(source in r#"(if!|for!|macro!|else!|else_if!|a!|!=|\$a|\$|a|α|\(|\)|::|[\n #=,{}?!]){0,45}"#) {
        let tree = parse_syntax(&source,Mode::Augmented);
        prop_assert_eq!(tree.syntax().text().to_string(),source);
    }
}

#[test]
fn native_comparisons_and_parameters_stay_literal_next_to_build_forms() {
    let root = parse(
        "if! yes {} else = no else_if != 3
                       macro! f($x = { if! yes { token } }) { call! = $FLAG|no$ }
                       f! = $FLAG$",
    );
    assert_eq!(
        texts(&root, Kind::MacroCall),
        ["call! = $FLAG|no$", "f! = $FLAG$"]
    );
    assert!(texts(&root, Kind::Reference).is_empty());
    assert_eq!(texts(&root, Kind::Entry), ["else = no", "else_if != 3"]);
}

#[test]
fn unclosed_form_bodies_keep_aligned_siblings() {
    for head in [
        "macro! f() {",
        "if! yes {",
        "for! $x in $xs {",
        "for! $x in {} {",
        "f! = {",
    ] {
        let source = format!("{head}\n    a = 1\ntier = 2");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert_eq!(tree.syntax().last_child().unwrap().text(), "tier = 2");
        assert_eq!(texts(&tree.syntax(), Kind::MissingRBrace), [""]);
        let complete = parse(&format!("{source}\n}}"));
        assert_eq!(complete.children().count(), 1);
    }
}

#[test]
fn aligned_build_forms_recover_only_in_unclosed_bodies() {
    for (item, kind) in [
        ("next! = yes", Kind::MacroCall),
        ("$id: m::next! = {}", Kind::MacroCall),
        ("if! yes {} else! {}", Kind::Conditional),
        ("for! $i in {} {}", Kind::Loop),
    ] {
        let source = format!("macro! f() {{\n    a = 1\n{item}");
        let tree = parse_syntax(&source, Mode::Augmented);
        let root = tree.syntax();
        assert_eq!(root.text().to_string(), source);
        assert_eq!(kinds(&root), [Kind::Macro, kind]);
        assert_eq!(root.last_child().unwrap().text(), item);
        assert_eq!(texts(&root, Kind::MissingRBrace), [""]);

        let complete = parse(&format!("{source}\n}}"));
        assert_eq!(kinds(&complete), [Kind::Macro]);
        assert_eq!(texts(&complete, kind), [item]);
    }
}

#[test]
fn native_parameter_punctuation_survives_in_build_values() {
    for param in ["$MY-PARAM$", "$MY.PARAM$", "$MY.PARAM|no$", "$scope:KEY$"] {
        let root = parse(&format!("call! = {param}"));
        assert_eq!(kinds(&root), [Kind::MacroCall]);
        assert_eq!(texts(&root, Kind::Scalar), [param]);
        assert!(texts(&root, Kind::Reference).is_empty());

        let root = parse(&format!(
            "macro! f($x={param}) {{ if! {param} == $x {{}} }}"
        ));
        assert_eq!(texts(&root, Kind::Scalar), [param, param]);
        assert_eq!(texts(&root, Kind::Reference), ["$x"]);
    }
    let root = parse("macro! f($x=$a.b,$y=$c) { if! $x&&$y||$z {} }");
    assert_eq!(
        texts(&root, Kind::Reference),
        ["$a.b", "$c", "$x", "$y", "$z"]
    );
}

#[test]
fn scope_casts_take_precedence_over_standalone_build_values() {
    for key in ["$x", "($x)"] {
        let source = format!("{key} as country = {{}}");
        let root = parse(&source);
        assert_eq!(kinds(&root), [Kind::Entry]);
        assert_eq!(texts(&root, Kind::Key), [key]);
        assert_eq!(texts(&root, Kind::ScopeCast), ["as country"]);
    }
    let list = parse("list = { $x as country ($x) }");
    assert_eq!(texts(&list, Kind::Reference), ["$x", "$x"]);
    assert!(texts(&list, Kind::ScopeCast).is_empty());
}

#[test]
fn native_lookahead_does_not_consume_build_syntax() {
    let root = parse("outer = { item { if! yes {} } }");
    assert_eq!(texts(&root, Kind::Conditional), ["if! yes {}"]);
    let root = parse("if! yes {} else::emit! = yes if :: emit! = foo(bar) ($x) = yes $x = yes");
    assert_eq!(
        texts(&root, Kind::MacroCall),
        ["else::emit! = yes", "if :: emit! = foo(bar)"]
    );
    assert_eq!(texts(&root, Kind::Entry), ["($x) = yes", "$x = yes"]);
    let source = "first = yes\nif! yes {} else?= yes";
    let tree = parse_syntax(source, Mode::Augmented);
    assert_eq!(tree.syntax().text().to_string(), source);
}

#[test]
fn unfinished_headers_keep_the_next_call() {
    let tree = parse_syntax("m! =\nnext > 2", Mode::Augmented);
    assert_eq!(tree.syntax().last_child().unwrap().text(), "next > 2");
    for head in ["first! =", "if!", "if! $a &&", "for! $i in"] {
        let source = format!("{head}\nnext! = yes");
        let tree = parse_syntax(&source, Mode::Augmented);
        assert_eq!(tree.syntax().text().to_string(), source);
        assert!(!tree.diagnostics().is_empty());
        assert_eq!(tree.syntax().last_child().unwrap().text(), "next! = yes");
    }
}
