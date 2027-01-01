# pdxscript

A standalone Rust library for PDXScript game-definition files and CWTools config syntax.
The crate has no game semantics, installation lookup, or file I/O. Callers provide decoded UTF-8
strings. It preserves item order and duplicate keys. It does not parse save files.

```rust
use pdxscript::script::{parse, serialize};

let document = parse("cost = 9007199254740993\ncost = 2", "example.txt")?;
assert!(document.diagnostics.is_empty());
let canonical = serialize(&document.items)?;
# Ok::<(), pdxscript::SyntaxError>(())
```

Use `parse_syntax` for byte preservation and typed access to the original source.

```rust
use pdxscript::script::{Mode, parse_syntax};

let source = "# original spelling\ncost = 002\n";
let tree = parse_syntax(source, Mode::Plain);
assert_eq!(tree.syntax().text().to_string(), source);
let entry = tree.root().entries().next().unwrap();
assert_eq!(entry.value().unwrap().syntax().text().to_string(), "002");
let document = tree.to_document("example.txt")?;
# Ok::<(), pdxscript::SyntaxError>(())
```

For a `.pdx` module, select `Mode::Augmented` to read registry markers, scope casts,
scripted functions and build-time forms. A cast such as `from as country = {}` puts a
`ScopeCast` between the key and operator. Read it with `entry.scope_cast()`.
Use `root.functions()` for scripted trigger and effect declarations. Each function
exposes its keyword, name, scope slots, parameters and ordinary script block.

Use `root.items()` or `block.items()` to find build-time forms. A top-level
`pub macro! study($tech) { ... }` produces a `Macro` node. A call such as
`id: research::study! = $tech` produces a `MacroCall` with a label, path and
reference. Loops, conditions and loop control use `Loop`, `Conditional`, `Break`
and `Continue`. A loop over a range has a `Range` child with both bounds.
Entry values can be `Value::Reference` or `Value::Parenthesized`. Native
`$FLAG$`, quoted text and inline math stay scalar. Parsing performs no expansion.

For a registry marker such as `tech_x: technology = {}`,
the colon must touch the key and trivia must separate it from the kind.
Native words such as `event_target:probe` stay intact in both modes.
Tape and document projection require a plain parse. Expand augmented syntax first.

```rust
use pdxscript::script::{Mode, parse_syntax};

let tree = parse_syntax("tech_x: technology = { cost = 2000 }", Mode::Augmented);
let entry = tree.root().entries().next().unwrap();
let marker = entry.marker().unwrap();
assert_eq!(marker.name().unwrap().text(), "technology");
```

The Rowan tree retains comments, whitespace, semicolons and a leading BOM. Input length must fit
32-bit byte offsets. Check `diagnostics()` for repairs and their byte ranges. The parser keeps
malformed items in error nodes and resumes at the next item. If a keyed block is still open
at end of input, an equally indented block assignment on a later line can start a sibling.
Balanced blocks ignore indentation. Check `error()` for failures that prevent projection.
Exceeding the nesting limit leaves the complete text under one error node. `to_tape(file)` projects the tree into
borrowed structural tokens with linked delimiters. `to_document(file)` builds the owned document
from that tape. The standalone `parse_tape` and `parse` functions use the same plain tree.

`script` provides owned syntax trees, checked constructors, canonical serialization, traversal,
conditional-region readers, and textual numeral helpers. Repairs (stray closing braces, missing
closing braces, and documented missing-assignment cases) are returned as diagnostics. Other syntax
errors return `SyntaxError`; nesting failures have their own `ErrorKind`. Numerals retain exact
canonical decimal digits. Arithmetic projection to `f64` is explicit and checked.

Serialization promises semantic round trips, not byte preservation. Comments and whitespace are
normally discarded; verbatim conditional regions preserve their body exactly. `without_spans`
removes location metadata for comparison. `walk_items` visits in pre-order with explicit child
context, skip/stop controls, and a policy for verbatim regions. `item_children` returns owned copies.

```rust
let document = pdxscript::cwt::parse("## cardinality = 0..1\nx = <tradition>", "rules.cwt");
assert!(document.diagnostics.is_empty());
assert_eq!(document.nodes[0].annotations[0].text, "cardinality = 0..1");
```

`cwt` preserves raw scalar spellings, `=`/`==`, bare values, nested blocks, and `##`, `###`, and
`####` annotations. It returns partial nodes plus explicit diagnostics, with no script repairs.
Consumers must surface diagnostics. Ownership of claims, annotation interpretation, and game
knowledge belong to consumers such as Atlas. CWT writing is not implemented.

Both modules share private source scanning and cursor operations. Their token boundaries, scalar
interpretation, and repair rules remain independent. Source spans use half-open UTF-8 byte offsets
and one-based lines. The script tape and owned document omit the leading BOM. The shared nesting
limit is 1,000 bodies; parsers and script serialization use explicit stacks.

## Provenance and port choices

Ported from `@pdx-ts/pdxscript` and the SDK's CWT reader at
`yeager-j/pdx-ts-sdk` source revision `400e92f00afb524371198bedd4f9cddfcab48f78`
(local source: `pdx-sdk/packages/pdxscript` and `packages/codegen-cwt/src/cwt`).
Original copyright and MIT terms are in LICENSE. GRAMMAR.md preserves the upstream grammar.

Rust uses enums, `Result`, owned strings, typed operators, and separate `scalar`, `boolean`, and
`numeral` constructors. All script items carry optional spans rather than only entry line numbers.
The CWT reader additionally retains four-hash documentation, escaped quotes, and end spans; it
reports incomplete input without silently repairing it. The PDXScript serializer remains compatible
with the pinned TypeScript canonical output. UTF-16-only unpaired surrogates are outside Rust `str`.

## Checks

```
cargo fmt --all -- --check
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --example conformance --locked
PDX_SDK_PATH=/path/to/pdx-sdk node tools/typescript-conformance.mjs
STELLARIS_PATH=/path/to/Stellaris PDX_SDK_PATH=/path/to/pdx-sdk node tools/typescript-conformance.mjs --vanilla
```

`tools/jomini-bench` is a separate development-only package that times `parse_tape`, `parse`, and
jomini's `TextTape` over an installed game's `common/` and `events/` scripts:

```
cd tools/jomini-bench && STELLARIS_PATH=/path/to/Stellaris cargo run --release
```

The game-free suite includes 98 frozen TypeScript grammar inputs, Rust API tests, and generated
properties. The optional development comparison requires Node and the pinned SDK checkout with its
dev dependencies. `--vanilla` compares both parsers across every shipped `common/**/*.txt` input,
then runs the pinned TypeScript corpus fixpoint and independent jomini differential with its named
differences. It fails when the installation is missing. No game launch is needed, and game files
are not committed. Updating fixtures requires an explicit `--write-fixtures` run and diff review.
