//! Lossless script syntax. Ranges are half-open UTF-8 byte offsets.
use super::{Document, TapeDiagnostic, grammar, parser};
use crate::SyntaxError;
use rowan::{GreenNode, GreenNodeBuilder, Language};
use std::ops::Range;

/// Grammar selected by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Mode {
    /// Native game and mod scripts.
    Plain,
    /// Feature modules with registry markers, scope casts scripted functions and build-time forms.
    Augmented,
}

macro_rules! kinds {
    ($($name:ident),*) => {
        /// Node and leaf kinds in the lossless tree.
        #[derive(Debug,Clone,Copy,PartialEq,Eq,PartialOrd,Ord,Hash)]
        #[repr(u16)]
        pub enum Kind { $(#[doc=stringify!($name)] $name,)* }
        const KINDS:&[Kind]=&[$(Kind::$name,)*];
    };
}
kinds!(
    Root,
    Entry,
    Key,
    Scalar,
    Block,
    HeadedBlock,
    Region,
    RawRegion,
    Error,
    MissingOperator,
    MissingRBrace,
    Bom,
    Whitespace,
    Semicolon,
    Comment,
    Word,
    Quoted,
    NativeMath,
    Operator,
    LBrace,
    RBrace,
    RegionOpen,
    RegionEnd,
    RawText,
    Unknown,
    RegistryMarker,
    Colon,
    Name,
    MissingName,
    ScopeCast,
    As,
    Function,
    ScriptedTrigger,
    ScriptedEffect,
    ScopeList,
    ScopeSlot,
    ScopeUnion,
    ParameterList,
    Parameter,
    Type,
    TypeArguments,
    LAngle,
    RAngle,
    LParen,
    RParen,
    Pipe,
    Comma,
    Question,
    MissingRParen,
    MissingBody,
    Macro,
    Pub,
    MacroKeyword,
    MacroParameter,
    Variable,
    Dollar,
    Reference,
    Dot,
    MacroCall,
    Label,
    Path,
    PathSeparator,
    Bang,
    Arguments,
    Loop,
    ForKeyword,
    Binding,
    Discard,
    InKeyword,
    Collection,
    Range,
    ExclusiveRange,
    InclusiveRange,
    Conditional,
    IfKeyword,
    ElseIf,
    Else,
    ElseIfKeyword,
    ElseKeyword,
    Break,
    Continue,
    ControlKeyword,
    Parenthesized,
    UnaryExpression,
    BinaryExpression
);

/// Rowan language for game script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Script {}
impl Language for Script {
    type Kind = Kind;
    fn kind_from_raw(raw: rowan::SyntaxKind) -> Kind {
        KINDS[raw.0 as usize]
    }
    fn kind_to_raw(kind: Kind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind as u16)
    }
}
/// A node with parent links and byte offsets.
pub type SyntaxNode = rowan::SyntaxNode<Script>;
/// A leaf with its original spelling.
pub type SyntaxToken = rowan::SyntaxToken<Script>;

/// An immutable tree and its diagnostics. The source backs borrowed tape projections.
#[derive(Debug, Clone)]
pub struct Parse<'a> {
    pub(super) mode: Mode,
    pub(super) source: &'a str,
    green: GreenNode,
    pub(super) diagnostics: Vec<TapeDiagnostic>,
    pub(super) failure: Option<SyntaxError>,
}
impl Parse<'_> {
    /// Create a local view over the shared green tree.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }
    /// Typed document root.
    pub fn root(&self) -> Root {
        Root(self.syntax())
    }
    /// Recoverable repairs in parser order.
    pub fn diagnostics(&self) -> &[TapeDiagnostic] {
        &self.diagnostics
    }
    /// Error preventing tape and document projection, before a caller supplies a file label.
    pub fn error(&self) -> Option<&SyntaxError> {
        self.failure.as_ref()
    }
    /// Build the owned document from a plain parse without parsing again.
    pub fn to_document(&self, file: &str) -> Result<Document, SyntaxError> {
        Ok(parser::build(&self.to_tape(file)?, file))
    }
}

// Defer construction so a failed conditional body can roll back to its opener.
pub(super) enum Event {
    Start(Kind, usize),
    Token(Kind, Range<usize>),
    Finish,
}

/// Parse script in the selected mode, retaining the full input even on syntax failure.
///
/// # Panics
/// The input must fit Rowan's 32-bit byte offsets.
pub fn parse_syntax(source: &str, mode: Mode) -> Parse<'_> {
    assert!(
        u32::try_from(source.len()).is_ok(),
        "source exceeds Rowan byte range"
    );
    let mut builder = GreenNodeBuilder::new();
    builder.start_node(Script::kind_to_raw(Kind::Root));
    let mut offset = 0;
    let result = grammar::events(source, mode);
    let (diagnostics, failure) = match result {
        Ok(grammar::Output {
            events,
            diagnostics: repairs,
            failure,
        }) => {
            for event in events {
                let at = match &event {
                    Event::Start(_, at) => *at,
                    Event::Token(_, span) => span.start,
                    Event::Finish => {
                        builder.finish_node();
                        continue;
                    }
                };
                trivia(&mut builder, &source[offset..at]);
                offset = at;
                match event {
                    Event::Start(kind, _) => builder.start_node(Script::kind_to_raw(kind)),
                    Event::Token(kind, span) => {
                        offset = span.end;
                        builder.token(Script::kind_to_raw(kind), &source[span]);
                    }
                    Event::Finish => unreachable!(),
                }
            }
            trivia(&mut builder, &source[offset..]);
            (repairs, failure)
        }
        Err(error) => {
            builder.start_node(Script::kind_to_raw(Kind::Error));
            builder.token(Script::kind_to_raw(Kind::Unknown), source);
            builder.finish_node();
            (Vec::new(), Some(error))
        }
    };
    builder.finish_node();
    Parse {
        mode,
        source,
        green: builder.finish(),
        diagnostics,
        failure,
    }
}

// Gaps between grammar events contain only trivia. Split them at their
// enclosing node, before starting the next child or consuming its delimiter.
fn trivia(builder: &mut GreenNodeBuilder<'_>, mut text: &str) {
    while !text.is_empty() {
        let (kind, len) = match text.as_bytes()[0] {
            b';' => (Kind::Semicolon, 1),
            b'#' => {
                let end = text.find('\n').unwrap_or(text.len());
                (Kind::Comment, text[..end].trim_end_matches('\r').len())
            }
            0xef => (Kind::Bom, 3),
            _ => (
                Kind::Whitespace,
                text.find([';', '#']).unwrap_or(text.len()),
            ),
        };
        builder.token(Script::kind_to_raw(kind), &text[..len]);
        text = &text[len..];
    }
}

macro_rules! view {
    ($name:ident) => {
        #[doc=concat!("Typed view of a ",stringify!($name)," node.")]
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $name(SyntaxNode);
        impl $name {
            /// Wrap a node of this kind.
            pub fn cast(node: SyntaxNode) -> Option<Self> {
                (node.kind() == Kind::$name).then_some(Self(node))
            }
            /// Access the node, its original text and byte range.
            pub fn syntax(&self) -> &SyntaxNode {
                &self.0
            }
        }
    };
}
view!(Root);
view!(Block);
view!(Entry);
view!(Key);
view!(RegistryMarker);

view!(ScopeCast);
view!(Function);
view!(ScopeSlot);
view!(Parameter);
view!(Type);

fn token(node: &SyntaxNode, kind: Kind) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == kind)
}

impl RegistryMarker {
    /// Bare registry kind, absent when the marker lacks a name.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.0, Kind::Name)
    }
}

impl ScopeCast {
    /// Scope following `as`, absent when repaired.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.0, Kind::Name)
    }
}

impl Root {
    /// Top-level scripted trigger and effect declarations in source order.
    pub fn functions(&self) -> impl Iterator<Item = Function> {
        self.items().filter_map(Function::cast)
    }
}

impl Function {
    /// The `scripted_trigger` or `scripted_effect` keyword.
    pub fn keyword(&self) -> Option<SyntaxToken> {
        self.0.first_token()
    }

    /// Declared function name.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.0, Kind::Name)
    }

    /// Written scope requirements, including the optional unnamed first slot.
    pub fn scopes(&self) -> impl Iterator<Item = ScopeSlot> {
        self.0
            .children()
            .filter(|n| n.kind() == Kind::ScopeList)
            .flat_map(|n| n.children())
            .filter_map(ScopeSlot::cast)
    }

    /// Parameters in declaration order.
    pub fn parameters(&self) -> impl Iterator<Item = Parameter> {
        self.0
            .children()
            .filter(|n| n.kind() == Kind::ParameterList)
            .flat_map(|n| n.children())
            .filter_map(Parameter::cast)
    }

    /// Ordinary script block, absent for a declaration without a body.
    pub fn body(&self) -> Option<Block> {
        self.0.children().find_map(Block::cast)
    }
}

impl ScopeSlot {
    /// Slot name, absent for the implicit `THIS` slot.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.0, Kind::Name)
    }

    /// Scope types separated by pipes, in source order.
    pub fn types(&self) -> impl Iterator<Item = SyntaxToken> {
        self.0
            .children()
            .filter(|n| n.kind() == Kind::ScopeUnion)
            .flat_map(|n| n.children_with_tokens())
            .filter_map(|e| e.into_token())
            .filter(|t| t.kind() == Kind::Name)
    }
}

impl Parameter {
    /// Written parameter name.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.0, Kind::Name)
    }

    /// Whether the author wrote `?` after the name.
    pub fn has_question_mark(&self) -> bool {
        token(&self.0, Kind::Question).is_some()
    }

    /// Explicit type annotation, if present.
    pub fn ty(&self) -> Option<Type> {
        self.0.children().find_map(Type::cast)
    }

    /// Written default, preserving its spelling and quotes.
    pub fn default_value(&self) -> Option<Value> {
        self.0.children().find_map(Value::cast)
    }
}

view!(Reference);
view!(Parenthesized);
view!(Scalar);
view!(HeadedBlock);
view!(Region);

macro_rules! body {
    ($name:ident) => {
        impl $name {
            /// Immediate items in source order, including anonymous blocks and regions.
            pub fn items(&self) -> impl Iterator<Item = SyntaxNode> {
                self.0
                    .children()
                    .filter(|n| !matches!(n.kind(), Kind::Error | Kind::MissingRBrace))
            }
            /// Immediate entries, including duplicates.
            pub fn entries(&self) -> impl Iterator<Item = Entry> {
                self.items().filter_map(Entry::cast)
            }
        }
    };
}
body!(Root);
body!(Block);
body!(Region);

/// A written assignment or comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorToken(SyntaxToken);
impl OperatorToken {
    /// Original token and byte range.
    pub fn syntax(&self) -> &SyntaxToken {
        &self.0
    }
    /// Operator represented by the spelling.
    pub fn operator(&self) -> super::Operator {
        super::Operator::parse(self.0.text()).expect("native operator")
    }
}
impl Entry {
    /// Key without surrounding trivia.
    pub fn key(&self) -> Option<Key> {
        self.0.children().find_map(Key::cast)
    }
    /// Registry marker between the key and operator in augmented script.
    pub fn marker(&self) -> Option<RegistryMarker> {
        self.0.children().find_map(RegistryMarker::cast)
    }
    /// Scope assertion between the key and operator in augmented script.
    pub fn scope_cast(&self) -> Option<ScopeCast> {
        self.0.children().find_map(ScopeCast::cast)
    }
    /// Written operator, absent for a repaired assignment.
    pub fn operator(&self) -> Option<OperatorToken> {
        self.0
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| t.kind() == Kind::Operator)
            .map(OperatorToken)
    }
    /// Direct value of this entry.
    pub fn value(&self) -> Option<Value> {
        self.0.children().find_map(Value::cast)
    }
}
/// Entry or parameter value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A word, quoted string or inline math.
    Scalar(Scalar),
    /// A braced body.
    Block(Block),
    /// A header and its braced body.
    HeadedBlock(HeadedBlock),
    /// Compiler variable with optional field access.
    Reference(Reference),
    /// Parenthesized build-time expression.
    Parenthesized(Parenthesized),
}
impl Value {
    fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            Kind::Scalar => Value::Scalar(Scalar(node)),
            Kind::Block => Value::Block(Block(node)),
            Kind::HeadedBlock => Value::HeadedBlock(HeadedBlock(node)),
            Kind::Reference => Value::Reference(Reference(node)),
            Kind::Parenthesized => Value::Parenthesized(Parenthesized(node)),
            _ => return None,
        })
    }

    /// Original node and byte range.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            Self::Scalar(s) => s.syntax(),
            Self::Block(b) => b.syntax(),
            Self::HeadedBlock(h) => h.syntax(),
            Self::Reference(r) => r.syntax(),
            Self::Parenthesized(p) => p.syntax(),
        }
    }
}
impl HeadedBlock {
    /// Body following the header.
    pub fn block(&self) -> Option<Block> {
        self.0.children().find_map(Block::cast)
    }
    /// Header preceding the block.
    pub fn header(&self) -> Option<Scalar> {
        self.0.children().find_map(Scalar::cast)
    }
}
