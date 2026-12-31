//! Iterative grammar and region rollback for script syntax.
mod augmented;

use super::{
    Operator, Repair, TapeDiagnostic, is_param_name,
    representable::terminates,
    syntax::{Event, Kind, Mode},
};
use crate::{
    ErrorKind, MAX_NESTING_DEPTH, Span, SyntaxError,
    source::{error, quoted_end},
};
use std::ops::Range;

pub(super) struct Output {
    pub events: Vec<Event>,
    pub diagnostics: Vec<TapeDiagnostic>,
    pub failure: Option<SyntaxError>,
}

pub(super) fn events(source: &str, mode: Mode) -> Result<Output, SyntaxError> {
    let start = if source.starts_with('\u{feff}') { 3 } else { 0 };
    parse_level(Lexer::new(source, start, 1), mode)
}

fn parse_level(lexer: Lexer<'_>, mode: Mode) -> Result<Output, SyntaxError> {
    let source = lexer.text;
    let mut parser = Parser {
        mode,
        source,
        failure: None,
        lexical_failure: false,
        events: Vec::with_capacity((source.len() - lexer.pos) / 6),
        diagnostics: Vec::new(),
        levels: vec![Level::new(lexer, None)],
        containers: Vec::new(),
    };
    parser.run()?;
    Ok(Output {
        events: parser.events,
        diagnostics: parser.diagnostics,
        failure: parser.failure,
    })
}

const SPACE: u8 = 1;
const TERMINATOR: u8 = 2;
static CLASS: [u8; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        if terminates(byte as u8 as char) {
            table[byte] |= TERMINATOR;
        }
        if matches!(byte as u8, b' ' | b'\t' | b'\r' | b'\n' | 11 | 12 | b';') {
            table[byte] |= SPACE;
        }
        byte += 1;
    }
    table
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lex {
    Word,
    Quoted,
    Op(Operator),
    Open,
    Close,
    Math,
    Bracket,
    Invalid,
    Region { negated: bool, body: usize },
}
/// A lexical token and its byte range.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lexeme {
    pub kind: Lex,
    pub start: usize,
    pub end: usize,
    /// One-based line of `start`.
    pub line: usize,
}
const EMPTY: Lexeme = Lexeme {
    kind: Lex::Bracket,
    start: 0,
    end: 0,
    line: 0,
};
/// A lexical failure: message at a token start.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LexError {
    pub at: usize,
    end: usize,
    pub message: &'static str,
}

/// Byte lexer bounded to one level: the whole document, or one region body. It counts lines as it
/// skips whitespace, which is cheaper than any later pass over the same bytes.
#[derive(Clone, Copy)]
pub(crate) struct Lexer<'a> {
    text: &'a str,
    pos: usize,
    line: usize,
}
impl<'a> Lexer<'a> {
    /// A lexer at `pos`, which is on one-based `line`.
    pub fn new(text: &'a str, pos: usize, line: usize) -> Self {
        Self { text, pos, line }
    }
    #[inline(always)]
    fn skip_trivia(&mut self) -> Option<u8> {
        let bytes = self.text.as_bytes();
        let mut pos = self.pos;
        let mut line = self.line;
        let first = loop {
            let Some(&byte) = bytes.get(pos) else {
                self.pos = pos;
                self.line = line;
                return None;
            };
            if CLASS[byte as usize] & SPACE != 0 {
                line += usize::from(byte == b'\n');
                pos += 1;
            } else if byte == b'#' {
                pos = bytes[pos..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |n| pos + n);
            } else {
                break byte;
            }
        };
        self.pos = pos;
        self.line = line;
        Some(first)
    }

    #[inline(always)]
    pub fn next(&mut self) -> Result<Option<Lexeme>, LexError> {
        let Some(first) = self.skip_trivia() else {
            return Ok(None);
        };
        let bytes = self.text.as_bytes();
        let start = self.pos;
        let line = self.line;
        let fail = |message| LexError {
            at: start,
            end: start + 1,
            message,
        };
        let rest = &bytes[start..];
        let (kind, end) = match first {
            b'{' => (Lex::Open, start + 1),
            b'}' => (Lex::Close, start + 1),
            b']' => (Lex::Bracket, start + 1),
            b'"' => {
                let close = quoted_end(bytes, start).ok_or(fail("Unterminated quoted string"))?;
                (Lex::Quoted, close + 1)
            }
            b'@' if rest.starts_with(b"@[") || rest.starts_with(b"@\\[") => {
                let size = find(rest, b']').ok_or(fail("Unterminated inline math"))? + 1;
                (Lex::Math, start + size)
            }
            b'[' if rest.starts_with(b"[[") => {
                let opener = find(rest, b']').ok_or(fail("Unterminated parameter opener"))?;
                let name = &self.text[start + 2..start + opener];
                if !is_param_name(name.strip_prefix('!').unwrap_or(name)) {
                    return Err(fail("Invalid parameter name"));
                }
                let body = start + opener + 1;
                let close =
                    region_end(self.text, body).ok_or(fail("Unterminated parameter region"))?;
                let negated = name.starts_with('!');
                (Lex::Region { negated, body }, close + 1)
            }
            b'=' | b'<' | b'>' | b'!' => {
                let equals = rest.get(1) == Some(&b'=');
                let (op, size) = match (first, equals) {
                    (b'!', false) => return Err(fail("Unexpected '!'")),
                    (b'!', true) => (Operator::NotEqual, 2),
                    (b'<', true) => (Operator::LessEqual, 2),
                    (b'>', true) => (Operator::GreaterEqual, 2),
                    (b'<', false) => (Operator::Less, 1),
                    (b'>', false) => (Operator::Greater, 1),
                    _ => (Operator::Assign, 1),
                };
                (Lex::Op(op), start + size)
            }
            _ => {
                let size = word_len(rest);
                if size == 0 {
                    return Err(fail("Unexpected delimiter"));
                }
                if rest[size - 1] == b'?' && rest.get(size) == Some(&b'=') {
                    return Err(LexError {
                        end: start + size + 1,
                        ..fail("Unsupported operator '?='")
                    });
                }
                (Lex::Word, start + size)
            }
        };
        self.pos = end;
        self.line = match kind {
            Lex::Quoted | Lex::Math | Lex::Region { .. } => line + newlines(&bytes[start..end]),
            _ => line,
        };
        Ok(Some(Lexeme {
            kind,
            start,
            end,
            line,
        }))
    }
}
pub(crate) fn newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}
/// Length of the word at the start of `bytes`: the index of the first terminator.
#[inline]
fn word_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&b| CLASS[b as usize] & TERMINATOR != 0)
        .unwrap_or(bytes.len())
}
fn find(bytes: &[u8], needle: u8) -> Option<usize> {
    bytes.iter().position(|&b| b == needle)
}
fn math_open(text: &[u8]) -> bool {
    text.starts_with(b"@[") || text.starts_with(b"@\\[")
}
/// Index of the `]` closing a region body starting at `start`, skipping comments, strings, math,
/// and nested region openers.
fn region_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = start;
    let mut depth = 1;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if rest[0] == b'#' {
            index += find(rest, b'\n').unwrap_or(rest.len());
        } else if rest[0] == b'"' {
            index = quoted_end(bytes, index)? + 1;
        } else if math_open(rest) {
            index += find(rest, b']')? + 1;
        } else if rest.starts_with(b"[[") {
            depth += 1;
            index += find(rest, b']')? + 1;
        } else if rest[0] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
            index += 1;
        } else {
            index += 1;
        }
    }
    None
}

/// The document or one region body. The old parser lexed a whole level before parsing it; levels
/// keep that boundary so lexical errors keep their precedence (see `Parser::recover`).
struct Level<'a> {
    lexer: Lexer<'a>,
    /// Tokens already lexed that must be read again, in order, before lexing resumes.
    replay: [Lexeme; 4],
    replay_start: usize,
    replay_len: usize,
    /// Whether the unlexed remainder is known to lex cleanly, so error recovery scans it once.
    clean_remainder: bool,
    region: Option<RegionMark>,
}
impl<'a> Level<'a> {
    fn new(lexer: Lexer<'a>, region: Option<RegionMark>) -> Self {
        Self {
            lexer,
            replay: [EMPTY; 4],
            replay_start: 0,
            replay_len: 0,
            clean_remainder: false,
            region,
        }
    }
    /// Returns `first` and then `rest` to the front of the stream.
    fn unread(&mut self, first: Lexeme, rest: &[Lexeme]) {
        self.unread_all(rest);
        self.unread_all(&[first]);
    }
    /// Returns tokens, in order, to the front of the stream; they were read before any pending ones.
    fn unread_all(&mut self, tokens: &[Lexeme]) {
        let pending = self.replay_len;
        let mut queue = [EMPTY; 4];
        queue[..tokens.len()].copy_from_slice(tokens);
        queue[tokens.len()..tokens.len() + pending]
            .copy_from_slice(&self.replay[self.replay_start..self.replay_start + pending]);
        self.replay = queue;
        self.replay_start = 0;
        self.replay_len = tokens.len() + pending;
    }
    /// The token after the current one, without consuming it.
    fn following(&self) -> Result<Option<Lexeme>, LexError> {
        if self.replay_len > 0 {
            return Ok(Some(self.replay[self.replay_start]));
        }
        {
            let mut lexer = self.lexer;
            lexer.next()
        }
    }
    /// First lexical error in the not-yet-lexed remainder of this level.
    fn remaining_error(&mut self) -> Option<LexError> {
        if self.clean_remainder {
            return None;
        }
        let mut lexer = self.lexer;
        loop {
            match lexer.next() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => return Some(e),
            }
        }
        self.clean_remainder = true;
        None
    }
}
struct RegionMark {
    lexeme: Lexeme,
    checkpoint: usize,
    diagnostics: usize,
    containers: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    Block,
    Build,
    Arguments,
    Collection,
    Conditional,
    ElseIf,
    Else,
}

struct OpenContainer {
    body: Body,
    keyed: bool,
    headed: bool,
    span: Range<usize>,
    sibling: Option<(usize, usize)>,
}

enum Failure {
    Lex(LexError),
    Syntax(Range<usize>, &'static str),
    Nesting(Range<usize>),
}
impl From<LexError> for Failure {
    fn from(e: LexError) -> Self {
        Self::Lex(e)
    }
}

#[derive(Clone, Copy)]
enum Marker {
    Named(Lexeme),
    MissingName,
}

struct Parser<'a> {
    mode: Mode,
    source: &'a str,
    failure: Option<SyntaxError>,
    lexical_failure: bool,
    events: Vec<Event>,
    diagnostics: Vec<TapeDiagnostic>,
    levels: Vec<Level<'a>>,
    containers: Vec<OpenContainer>,
}
impl<'a> Parser<'a> {
    fn run(&mut self) -> Result<(), SyntaxError> {
        loop {
            match self.drive() {
                Ok(()) => return Ok(()),
                Err(failure) => self.recover(failure)?,
            }
        }
    }

    /// Next token of the innermost level: replayed tokens first, then the lexer.
    #[inline(always)]
    fn next(&mut self) -> Result<Option<Lexeme>, LexError> {
        let level = self.levels.last_mut().expect("level");
        if level.replay_len > 0 {
            let token = level.replay[level.replay_start];
            level.replay_start += 1;
            level.replay_len -= 1;
            return Ok(Some(token));
        }
        match level.lexer.next() {
            Err(e) if level.region.is_none() => {
                // Lookahead must see a token even on failure, so it can finish
                // the preceding item and replay the bad token in source order.
                let lexer = &mut level.lexer;
                let rest = &lexer.text[e.at..];
                let end = if rest.starts_with(['"', '[']) || math_open(rest.as_bytes()) {
                    e.at + rest.find(['\r', '\n']).unwrap_or(rest.len())
                } else {
                    e.end
                };
                lexer.line += newlines(&lexer.text.as_bytes()[lexer.pos..e.at]);
                lexer.pos = end;
                let token = Lexeme {
                    kind: Lex::Invalid,
                    start: e.at,
                    end: lexer.pos,
                    line: lexer.line,
                };
                if !self.lexical_failure {
                    self.failure = Some(self.error(e.at..e.at, e.message));
                    self.lexical_failure = true;
                }
                Ok(Some(token))
            }
            result => result,
        }
    }

    /// Parses items until the document is complete. Grammar state lives in control flow: each
    /// position that reads a token has its own call site, which keeps branches predictable.
    fn drive(&mut self) -> Result<(), Failure> {
        let mut carry = None;
        loop {
            let first = match carry.take() {
                Some(token) => token,
                None => match self.next()? {
                    Some(token) => token,
                    None if self.end_level() => continue,
                    None => return Ok(()),
                },
            };
            if self.mode == Mode::Augmented && self.in_arguments() && first.kind != Lex::Close {
                self.check_argument(first);
            }
            if !matches!(first.kind, Lex::Word | Lex::Quoted) {
                self.item(first)?;
                continue;
            }
            if self.mode == Mode::Augmented && self.build_item(first)? {
                continue;
            }
            if self.mode == Mode::Augmented && self.depth() == 0 && self.function(first)? {
                continue;
            }
            let Some(second) = self.next()? else {
                self.scalar(first);
                continue;
            };
            if self.mode == Mode::Augmented && self.scope_cast(first, second)? {
                continue;
            }
            let (marker, second) = self.marker(first, second)?;
            match second.kind {
                Lex::Op(_) => {
                    let missing_value = |parser: &mut Self| {
                        let tokens: &[_] = match marker {
                            Some(Marker::Named(name)) => &[first, name, second],
                            _ => &[first, second],
                        };
                        parser.bad_item(tokens, Repair::MissingValue, "Missing value")
                    };
                    let Some(value) = self.next()? else {
                        missing_value(self)?;
                        continue;
                    };
                    let group =
                        self.mode == Mode::Augmented && self.source[value.start..].starts_with('(');
                    let next_key = !group
                        && matches!(value.kind, Lex::Word | Lex::Quoted)
                        && matches!(self.level().following(), Ok(Some(t)) if matches!(t.kind, Lex::Op(_)));
                    if next_key || matches!(value.kind, Lex::Close | Lex::Region { .. }) {
                        missing_value(self)?;
                        carry = Some(value);
                        continue;
                    }
                    if matches!(value.kind, Lex::Invalid | Lex::Bracket | Lex::Op(_)) {
                        let tokens: &[_] = match marker {
                            Some(Marker::Named(name)) => &[first, name, second, value],
                            _ => &[first, second, value],
                        };
                        self.bad_item(tokens, self.invalid_kind(value), "Expected a value")?;
                        continue;
                    }
                    if value.kind == Lex::Open
                        || self
                            .containers
                            .last()
                            .is_some_and(|c| c.body != Body::Block)
                    {
                        self.mark_sibling(first);
                    }
                    self.key(first, marker, Some(second));
                    if self.mode == Mode::Augmented && self.build_value(value) {
                        self.events.push(Event::Finish);
                        continue;
                    }
                    match value.kind {
                        Lex::Open => self.open(true, None, first, value)?,
                        Lex::Word => match self.next()? {
                            Some(open)
                                if open.kind == Lex::Open
                                    && self.same_line(value.start, open.start) =>
                            {
                                self.open(true, Some(value), first, open)?;
                            }
                            next => {
                                self.scalar(value);
                                self.events.push(Event::Finish);
                                carry = next;
                            }
                        },
                        Lex::Quoted | Lex::Math => {
                            self.scalar(value);
                            self.events.push(Event::Finish);
                        }
                        _ => {
                            return Err(Failure::Syntax(
                                value.start..value.end,
                                "Expected a value",
                            ));
                        }
                    }
                }
                Lex::Open if let Some(Marker::Named(name)) = marker => {
                    self.mark_sibling(first);
                    self.diagnostics.push(TapeDiagnostic {
                        kind: Repair::OperatorLessEntry,
                        span: name.start..name.end,
                    });
                    self.key(first, marker, None);
                    self.open(true, None, first, second)?;
                }
                Lex::Open if self.same_line(first.start, second.start) => {
                    self.block(first, second)?;
                }
                _ => {
                    self.scalar(first);
                    carry = Some(second);
                }
            }
        }
    }

    // Match only at an item boundary. A pending value always owns its whole word.
    fn marker(&mut self, key: Lexeme, next: Lexeme) -> Result<(Option<Marker>, Lexeme), LexError> {
        let spelling = &self.source[key.start..key.end];
        if self.mode == Mode::Plain
            || key.kind != Lex::Word
            || key.end == next.start
            || spelling == ":"
            || !spelling.ends_with(':')
            || spelling.ends_with("::")
        {
            return Ok((None, next));
        }

        match next.kind {
            Lex::Op(Operator::Assign) => Ok((Some(Marker::MissingName), next)),
            Lex::Word if !self.source[next.start..next.end].ends_with('!') => {
                if let Some(after) = self.level().following()?
                    && matches!(after.kind, Lex::Op(Operator::Assign) | Lex::Open)
                {
                    self.next()?;
                    return Ok((Some(Marker::Named(next)), after));
                }
                Ok((None, next))
            }
            _ => Ok((None, next)),
        }
    }

    /// `word {` on one line: an entry at document level, or inside a body when `word op` follows
    /// the brace; otherwise a scalar followed by an anonymous body.
    fn block(&mut self, word: Lexeme, open: Lexeme) -> Result<(), Failure> {
        if self.levels.len() > 1 || !self.containers.is_empty() {
            let after = self.next()?;
            let after_that = match after {
                Some(_) => self.next()?,
                None => None,
            };
            let entry = after.is_some_and(|t| matches!(t.kind, Lex::Word | Lex::Quoted))
                && after_that.is_some_and(|t| matches!(t.kind, Lex::Op(_)));
            let read: [Lexeme; 2] = [after.unwrap_or(EMPTY), after_that.unwrap_or(EMPTY)];
            let read = &read[..usize::from(after.is_some()) + usize::from(after_that.is_some())];
            if !entry {
                self.scalar(word);
                self.level().unread(open, read);
                return Ok(());
            }
            self.level().unread_all(read);
        }
        self.diagnostics.push(TapeDiagnostic {
            kind: Repair::OperatorLessEntry,
            span: word.start..word.end,
        });
        self.key(word, None, None);
        self.open(true, None, word, open)
    }

    /// An item that does not start with a word.
    #[inline(always)]
    fn item(&mut self, token: Lexeme) -> Result<(), Failure> {
        match token.kind {
            Lex::Word | Lex::Quoted => unreachable!("words start entries in `drive`"),
            Lex::Math => self.scalar(token),
            Lex::Open => self.open(false, None, token, token)?,
            Lex::Close if self.containers.len() > self.level_containers() => {
                let open = self.containers.pop().expect("container");
                let body = open.body;
                self.close(open, Some(token));
                if matches!(body, Body::Collection | Body::Conditional | Body::ElseIf) {
                    self.after_body(body, token)?;
                }
            }
            Lex::Close => {
                self.start(Kind::Error, token.start);
                self.leaf(Kind::RBrace, token);
                self.events.push(Event::Finish);
                self.diagnostics.push(TapeDiagnostic {
                    kind: Repair::StrayClosingBrace,
                    span: token.start..token.end,
                });
            }
            Lex::Invalid | Lex::Bracket | Lex::Op(_) => {
                self.bad_item(
                    &[token],
                    self.invalid_kind(token),
                    "Expected a key or value",
                )?;
            }
            Lex::Region { body, .. } => self.enter_region(token, body)?,
        }
        Ok(())
    }

    fn invalid_kind(&self, token: Lexeme) -> Repair {
        if token.kind != Lex::Invalid {
            Repair::UnexpectedToken
        } else if self.source.as_bytes()[token.start] == b'"' {
            Repair::UnterminatedString
        } else {
            Repair::InvalidToken
        }
    }

    fn bad_item(
        &mut self,
        tokens: &[Lexeme],
        kind: Repair,
        message: &'static str,
    ) -> Result<(), Failure> {
        let token = tokens.last().expect("offending token");
        let span = tokens[0].start..token.end;
        if self.levels.len() > 1 {
            return Err(Failure::Syntax(token.start..token.end, message));
        }
        if self.failure.is_none() {
            self.failure = Some(self.error(token.start..token.end, message));
        }
        self.start(Kind::Error, span.start);
        for &part in tokens {
            let leaf = match part.kind {
                Lex::Word => Kind::Word,
                Lex::Quoted => Kind::Quoted,
                Lex::Op(_) => Kind::Operator,
                _ => Kind::Unknown,
            };
            self.leaf(leaf, part);
        }
        self.events.push(Event::Finish);
        self.diagnostics.push(TapeDiagnostic { kind, span });
        Ok(())
    }

    // Only use alignment if EOF proves that this parent has no closing brace.
    fn mark_sibling(&mut self, key: Lexeme) {
        if self.levels.len() != 1 {
            return;
        }
        let Some(parent) = self.containers.last_mut() else {
            return;
        };
        if !parent.keyed || parent.sibling.is_some() {
            return;
        }
        let indent = |at| {
            self.source[..at]
                .rsplit('\n')
                .next()
                .unwrap()
                .trim_start_matches('\u{feff}')
        };
        if !self.source[..key.start].ends_with([' ', '\t', '\n']) {
            return;
        }
        let prefix = indent(key.start);
        if prefix.trim().is_empty() && prefix == indent(parent.span.start) {
            parent.sibling = Some((self.events.len(), key.start));
        }
    }

    fn enter_region(&mut self, token: Lexeme, body: usize) -> Result<(), Failure> {
        if self.depth() >= MAX_NESTING_DEPTH {
            return Err(Failure::Nesting(token.start..token.end));
        }
        let checkpoint = self.events.len();
        self.start(Kind::Region, token.start);
        self.events
            .push(Event::Token(Kind::RegionOpen, token.start..body));
        let mark = RegionMark {
            lexeme: token,
            checkpoint,
            diagnostics: self.diagnostics.len(),
            containers: self.containers.len(),
        };
        let lexer = Lexer::new(&self.source[..token.end - 1], body, token.line);
        self.levels.push(Level::new(lexer, Some(mark)));
        Ok(())
    }

    fn start(&mut self, kind: Kind, offset: usize) {
        self.events.push(Event::Start(kind, offset));
    }
    fn leaf(&mut self, kind: Kind, token: Lexeme) {
        self.events.push(Event::Token(kind, token.start..token.end));
    }
    fn start_entry(&mut self, key: Lexeme) {
        self.start(Kind::Entry, key.start);
        self.start(Kind::Key, key.start);
        self.scalar(key);
        self.events.push(Event::Finish);
    }
    fn key(&mut self, mut key: Lexeme, marker: Option<Marker>, op: Option<Lexeme>) {
        if marker.is_some() {
            key.end -= 1;
        }
        self.start_entry(key);
        let mut end = key.end;
        if let Some(marker) = marker {
            self.start(Kind::RegistryMarker, key.end);
            let colon = key.end..key.end + 1;
            self.events.push(Event::Token(Kind::Colon, colon.clone()));
            match marker {
                Marker::Named(name) => {
                    self.leaf(Kind::Name, name);
                    end = name.end;
                }
                Marker::MissingName => {
                    self.start(Kind::MissingName, colon.end);
                    self.events.push(Event::Finish);
                    self.diagnostics.push(TapeDiagnostic {
                        kind: Repair::MissingName,
                        span: colon,
                    });
                }
            }
            self.events.push(Event::Finish);
        }
        if let Some(op) = op {
            self.leaf(Kind::Operator, op);
        } else {
            self.start(Kind::MissingOperator, end);
            self.events.push(Event::Finish);
        }
    }
    fn scalar(&mut self, token: Lexeme) {
        self.start(Kind::Scalar, token.start);
        self.leaf(
            match token.kind {
                Lex::Quoted => Kind::Quoted,
                Lex::Math => Kind::NativeMath,
                _ => Kind::Word,
            },
            token,
        );
        self.events.push(Event::Finish);
    }
    fn close(&mut self, open: OpenContainer, token: Option<Lexeme>) {
        if let Some(token) = token {
            self.leaf(Kind::RBrace, token);
        } else {
            self.start(
                Kind::MissingRBrace,
                open.sibling.map_or(self.source.len(), |(_, at)| at),
            );
            self.events.push(Event::Finish);
        }
        self.events.push(Event::Finish);
        if open.headed {
            self.events.push(Event::Finish);
        }
        if matches!(open.body, Body::ElseIf | Body::Else) {
            self.events.push(Event::Finish);
        }
        let continues = matches!(
            open.body,
            Body::Conditional | Body::ElseIf | Body::Collection
        );
        if open.keyed && (token.is_none() || !continues) {
            self.events.push(Event::Finish);
        }
    }
    fn level(&mut self) -> &mut Level<'a> {
        self.levels.last_mut().expect("level")
    }
    fn level_containers(&self) -> usize {
        self.levels
            .last()
            .expect("level")
            .region
            .as_ref()
            .map_or(0, |r| r.containers)
    }
    fn depth(&self) -> usize {
        self.containers.len() + self.levels.len() - 1
    }
    fn same_line(&self, from: usize, to: usize) -> bool {
        !self.source.as_bytes()[from..to].contains(&b'\n')
    }

    /// Opens a body after its `{` was read. The repair span of an unclosed body is the key when
    /// present, otherwise the `{`.
    #[inline(always)]
    fn open(
        &mut self,
        keyed: bool,
        header: Option<Lexeme>,
        key_token: Lexeme,
        open: Lexeme,
    ) -> Result<(), Failure> {
        self.open_body(Body::Block, keyed, header, key_token, open)
    }

    fn open_body(
        &mut self,
        body: Body,
        keyed: bool,
        header: Option<Lexeme>,
        key_token: Lexeme,
        open: Lexeme,
    ) -> Result<(), Failure> {
        if self.depth() >= MAX_NESTING_DEPTH {
            return Err(self.nesting_failure());
        }
        if let Some(header) = header {
            self.start(Kind::HeadedBlock, header.start);
            self.scalar(header);
        }
        self.start(
            match body {
                Body::Arguments => Kind::Arguments,
                Body::Collection => Kind::Collection,
                _ => Kind::Block,
            },
            open.start,
        );
        self.leaf(Kind::LBrace, open);
        self.containers.push(OpenContainer {
            body,
            keyed,
            headed: header.is_some(),
            span: key_token.start..key_token.end,
            sibling: None,
        });
        Ok(())
    }

    /// A nesting failure spans the token after the opener, or the level's end, as before.
    #[cold]
    fn nesting_failure(&mut self) -> Failure {
        let level = self.levels.last().expect("level");
        match level.following() {
            Ok(Some(next)) => Failure::Nesting(next.start..next.end),
            Ok(None) => Failure::Nesting(match &level.region {
                Some(region) => region.lexeme.start..region.lexeme.end,
                None => self.source.len()..self.source.len(),
            }),
            Err(e) => Failure::Lex(e),
        }
    }

    /// Handles exhaustion of the innermost level; returns false when the document is complete.
    fn end_level(&mut self) -> bool {
        let base = self.level_containers();
        if self.levels.len() == 1 {
            while let Some(open) = self.containers.pop() {
                self.diagnostics.push(TapeDiagnostic {
                    kind: if open.sibling.is_some() {
                        Repair::MissingClosingBrace
                    } else {
                        Repair::UnclosedAtEof
                    },
                    span: open.span.clone(),
                });
                let sibling = open.sibling;
                let end = self.events.len();
                self.close(open, None);
                if let Some((index, _)) = sibling {
                    let added = self.events.len() - end;
                    self.events[index..].rotate_right(added);
                }
            }
            return false;
        }
        let level = self.levels.pop().expect("region level");
        let region = level.region.expect("region mark");
        let verbatim = self.containers.len() > base
            || self.diagnostics[region.diagnostics..]
                .iter()
                .any(|d| !matches!(d.kind, Repair::OperatorLessEntry | Repair::MissingName));
        if verbatim {
            self.fall_back(region);
        } else {
            let lexeme = region.lexeme;
            self.events
                .push(Event::Token(Kind::RegionEnd, lexeme.end - 1..lexeme.end));
            self.events.push(Event::Finish);
        }
        true
    }

    fn fall_back(&mut self, region: RegionMark) {
        self.events.truncate(region.checkpoint);
        self.diagnostics.truncate(region.diagnostics);
        self.containers.truncate(region.containers);
        let Lex::Region { body, .. } = region.lexeme.kind else {
            unreachable!()
        };
        let token = region.lexeme;
        self.start(Kind::RawRegion, token.start);
        self.events
            .push(Event::Token(Kind::RegionOpen, token.start..body));
        self.events
            .push(Event::Token(Kind::RawText, body..token.end - 1));
        self.events
            .push(Event::Token(Kind::RegionEnd, token.end - 1..token.end));
        self.events.push(Event::Finish);
    }

    /// Resolves a failure the way tokenize-then-parse did: a lexical error anywhere in an enclosing
    /// level wins (outermost first); otherwise a nesting error is fatal and any other error fails
    /// the innermost level. A failed region becomes verbatim text; a failed document is an error.
    fn recover(&mut self, failure: Failure) -> Result<(), SyntaxError> {
        let innermost = self.levels.len() - 1;
        let lexical = matches!(failure, Failure::Lex(_));
        // Document-level lexical errors become local tokens when reached.
        for index in 1..self.levels.len() {
            if index == innermost && lexical {
                break;
            }
            if let Some(e) = self.levels[index].remaining_error() {
                return self.fail_level(index, Failure::Lex(e));
            }
        }
        if let Failure::Nesting(span) = failure {
            return Err(SyntaxError {
                kind: ErrorKind::NestingLimit,
                ..self.error(span, "Nesting exceeds supported limit")
            });
        }
        self.fail_level(innermost, failure)
    }
    fn fail_level(&mut self, index: usize, failure: Failure) -> Result<(), SyntaxError> {
        if index == 0 {
            return Err(match failure {
                Failure::Lex(e) => self.error(e.at..e.at, e.message),
                Failure::Syntax(span, message) => self.error(span, message),
                Failure::Nesting(_) => unreachable!("nesting failures are reported directly"),
            });
        }
        self.levels.truncate(index + 1);
        let region = self
            .levels
            .pop()
            .expect("level")
            .region
            .expect("region mark");
        self.fall_back(region);
        Ok(())
    }
    fn error(&self, span: Range<usize>, message: &str) -> SyntaxError {
        error("", line_span(self.source, span), message)
    }
}

/// A span with one-based lines, counted from the start of `source`.
pub(crate) fn line_span(source: &str, span: Range<usize>) -> Span {
    let line = |at: usize| {
        source.as_bytes()[..at]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
            + 1
    };
    Span {
        start: span.start,
        end: span.end,
        line: line(span.start),
        end_line: line(span.end),
    }
}
