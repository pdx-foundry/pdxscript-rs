//! Projection of plain syntax into a borrowed structural tape.
use super::syntax::{Kind, Mode, Parse, parse_syntax};
use super::{Operator, Repair};
use crate::SyntaxError;
use std::ops::Range;

/// One structural event on a [`Tape`], in source order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// Key of an entry. The value follows: a scalar, or a `Header` and/or `Open`.
    Key {
        /// Assignment or comparison between key and value.
        op: Operator,
        /// Whether the key was written in quotes.
        quoted: bool,
    },
    /// Unquoted header such as `rgb` in `color = rgb { ... }`; an `Open` follows.
    Header,
    /// Start of a braced body.
    Open {
        /// Tape index of the matching `Close`.
        close: usize,
    },
    /// End of a braced body. An empty span at the end of input closes an unclosed body; the
    /// tape then also carries an `UnclosedAtEof` repair.
    Close {
        /// Tape index of the matching `Open`.
        open: usize,
    },
    /// Unquoted scalar, not yet classified as a number, boolean, variable, or string.
    Bare,
    /// Quoted scalar; escapes are not decoded.
    Quoted,
    /// Inline math such as `@[ 1 + 2 ]`, including delimiters.
    Math,
    /// Opener `[[name]` of a balanced conditional region whose body follows.
    Region {
        /// Tests absence when true.
        negated: bool,
        /// Tape index of the matching `RegionEnd`.
        end: usize,
    },
    /// Closing `]` of a balanced conditional region.
    RegionEnd {
        /// Tape index of the matching `Region`.
        start: usize,
    },
    /// Whole conditional region `[[name] body ]` whose body is kept verbatim.
    RegionText {
        /// Tests absence when true.
        negated: bool,
    },
}

/// A tape event and the source bytes it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
    line: usize,
}
impl Token {
    /// Event kind.
    #[inline]
    pub fn kind(&self) -> TokenKind {
        self.kind
    }
    /// Half-open UTF-8 byte range in the original source, including any leading BOM.
    #[inline]
    pub fn span(&self) -> Range<usize> {
        self.start..self.end
    }
    /// One-based line of the token's first byte.
    #[inline]
    pub fn line(&self) -> usize {
        self.line
    }
}

/// A repair applied while building the tape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapeDiagnostic {
    /// Repair category.
    pub kind: Repair,
    /// Half-open UTF-8 byte range of the affected source.
    pub span: Range<usize>,
}

/// Borrowed parse of one game-definition source.
#[derive(Clone, Debug)]
pub struct Tape<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    diagnostics: Vec<TapeDiagnostic>,
}
impl<'a> Tape<'a> {
    /// Source the spans index into.
    #[inline]
    pub fn source(&self) -> &'a str {
        self.source
    }
    /// Events in source order.
    #[inline]
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }
    /// Repairs in the order they were applied.
    #[inline]
    pub fn diagnostics(&self) -> &[TapeDiagnostic] {
        &self.diagnostics
    }
    /// Text of a key, header, or scalar without quotes; for regions, the parameter name without `!`.
    /// Other tokens return their source text.
    #[inline]
    pub fn text(&self, token: &Token) -> &'a str {
        let (start, end) = (token.start, token.end);
        match token.kind {
            TokenKind::Key { quoted: true, .. } | TokenKind::Quoted => {
                &self.source[start + 1..end - 1]
            }
            TokenKind::Region { negated, .. } | TokenKind::RegionText { negated } => {
                let name = &self.source[start + 2..self.name_end(token)];
                if negated { &name[1..] } else { name }
            }
            _ => &self.source[start..end],
        }
    }
    /// Verbatim body of a `RegionText`, excluding the opener and closing `]`.
    pub fn region_body(&self, token: &Token) -> &'a str {
        &self.source[self.name_end(token) + 1..token.end - 1]
    }
    fn name_end(&self, token: &Token) -> usize {
        token.start
            + self.source.as_bytes()[token.start..]
                .iter()
                .position(|&b| b == b']')
                .expect("region opener")
    }
}

/// Parses decoded game-definition source into a tape. Repairs are recorded; syntax and nesting
/// errors fail with the same error `parse` reports.
pub fn parse_tape<'a>(source: &'a str, file: &str) -> Result<Tape<'a>, SyntaxError> {
    parse_syntax(source, Mode::Plain).to_tape(file)
}

impl<'a> Parse<'a> {
    /// Project a plain tree to structural events borrowing the original source.
    pub fn to_tape(&self, file: &str) -> Result<Tape<'a>, SyntaxError> {
        use super::syntax::Entry;
        use TokenKind::*;
        if let Some(error) = self.error() {
            return Err(SyntaxError {
                file: file.into(),
                ..error.clone()
            });
        }
        if self.mode == Mode::Augmented {
            return Err(crate::source::error(
                file,
                super::grammar::line_span(self.source, 0..0),
                "Expand augmented script before projecting to a plain tape",
            ));
        }
        let mut tokens: Vec<Token> = Vec::new();
        let mut stack = Vec::new();
        let mut line = 1;
        for element in self.syntax().descendants_with_tokens() {
            let range = element.text_range();
            let start = usize::from(range.start());
            let end = usize::from(range.end());
            let text = &self.source[start..end];
            let first_line = line;
            if element.as_token().is_some() {
                line += super::grammar::newlines(text.as_bytes());
            }
            let index = tokens.len();
            let kind = match element.kind() {
                Kind::Scalar => {
                    let parent = element.parent().expect("scalar parent");
                    match parent.kind() {
                        Kind::Key => {
                            let entry = parent.parent().and_then(Entry::cast).expect("entry");
                            let op = entry.operator().map_or(Operator::Assign, |t| t.operator());
                            Key {
                                op,
                                quoted: text.starts_with('"'),
                            }
                        }
                        Kind::HeadedBlock => Header,
                        _ => match element.as_node().unwrap().first_token().unwrap().kind() {
                            Kind::Quoted => Quoted,
                            Kind::NativeMath => Math,
                            _ => Bare,
                        },
                    }
                }
                Kind::RawRegion => RegionText {
                    negated: text.starts_with("[[!"),
                },
                Kind::RegionOpen | Kind::RegionEnd
                    if element.parent().unwrap().kind() == Kind::RawRegion =>
                {
                    continue;
                }
                Kind::RegionOpen => {
                    stack.push(index);
                    Region {
                        negated: text.starts_with("[[!"),
                        end: 0,
                    }
                }
                Kind::RegionEnd => {
                    let start = stack.pop().expect("region opener");
                    let Region { end, .. } = &mut tokens[start].kind else {
                        unreachable!()
                    };
                    *end = index;
                    RegionEnd { start }
                }
                Kind::LBrace => {
                    stack.push(index);
                    Open { close: 0 }
                }
                Kind::RBrace if element.parent().unwrap().kind() == Kind::Error => continue,
                Kind::RBrace | Kind::MissingRBrace => {
                    let open = stack.pop().expect("open block");
                    tokens[open].kind = Open { close: index };
                    Close { open }
                }
                _ => continue,
            };
            tokens.push(Token {
                kind,
                start,
                end,
                line: first_line,
            });
        }
        Ok(Tape {
            source: self.source,
            tokens,
            diagnostics: self.diagnostics.clone(),
        })
    }
}
