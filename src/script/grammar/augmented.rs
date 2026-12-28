//! Augmented item heads. Resume the ordinary item parser at the opening brace.
use super::{
    CLASS, Event, Failure, Kind, Lex, Lexeme, Lexer, Operator, Parser, Repair, TERMINATOR,
    TapeDiagnostic,
};

impl Parser<'_> {
    pub(super) fn scope_cast(&mut self, key: Lexeme, keyword: Lexeme) -> Result<bool, Failure> {
        let mut probe = Lexer::new(self.level().lexer.text, keyword.end, keyword.line);
        let Some((name, op, open)) = cast_head(key, keyword, &mut probe) else {
            return Ok(false);
        };

        self.level().lexer = probe;
        self.level().replay_len = 0;
        self.mark_sibling(key);
        self.start_entry(key);
        self.start(Kind::ScopeCast, keyword.start);
        self.leaf(Kind::As, keyword);
        if let Some(name) = name {
            self.leaf(Kind::Name, name);
        } else {
            self.start(Kind::MissingName, keyword.end);
            self.events.push(Event::Finish);
            self.diagnostics.push(TapeDiagnostic {
                kind: Repair::MissingName,
                span: keyword.start..keyword.end,
            });
        }
        self.events.push(Event::Finish);
        self.leaf(Kind::Operator, op);
        self.open(true, None, key, open)?;
        Ok(true)
    }

    pub(super) fn function(&mut self, keyword: Lexeme) -> Result<bool, Failure> {
        let checkpoint = self.events.len();
        let Some(mut signature) = Signature::begin(self.source, keyword, &mut self.events) else {
            return Ok(false);
        };
        let paren = signature.cursor.pos;
        let complete = signature.parameters().is_some();
        let mut cursor = signature.cursor;
        // Parentheses can be part of a native key, as in `check() = yes`.
        if complete && matches!(cursor.skip_trivia(), Some(b'=' | b'<' | b'>' | b'!')) {
            self.events.truncate(checkpoint);
            return Ok(false);
        }
        if !complete {
            self.diagnostics.push(TapeDiagnostic {
                kind: Repair::UnexpectedToken,
                span: paren..paren + 1,
            });
        }

        if cursor.skip_trivia() == Some(b'{') {
            let open = cursor.next()?.expect("opening brace");
            self.open(true, None, keyword, open)?;
        } else {
            if complete {
                self.diagnostics.push(TapeDiagnostic {
                    kind: Repair::MissingValue,
                    span: keyword.start..keyword.end,
                });
            }
            self.start(Kind::MissingBody, signature_end(&self.events));
            self.events.push(Event::Finish);
            self.events.push(Event::Finish);
        }
        self.level().lexer = cursor;
        Ok(true)
    }
}

fn signature_end(events: &[Event]) -> usize {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Token(_, span) => Some(span.end),
            _ => None,
        })
        .expect("function keyword")
}

// Look ahead without committing a native sequence such as `from as country = yes`.
fn cast_head(
    key: Lexeme,
    keyword: Lexeme,
    probe: &mut Lexer<'_>,
) -> Option<(Option<Lexeme>, Lexeme, Lexeme)> {
    let text = probe.text;
    if key.kind != Lex::Word
        || &text[keyword.start..keyword.end] != "as"
        || text[key.start..key.end].ends_with(':')
    {
        return None;
    }
    let first = probe.next().ok()??;
    let (name, op) =
        if first.kind == Lex::Word && text[first.start..first.end].chars().all(name_char) {
            (Some(first), probe.next().ok()??)
        } else {
            (None, first)
        };
    if op.kind != Lex::Op(Operator::Assign) {
        return None;
    }
    let open = probe.next().ok()??;
    (open.kind == Lex::Open).then_some((name, op, open))
}

fn starts_item(mut probe: Lexer<'_>) -> bool {
    let Ok(Some(key)) = probe.next() else {
        return false;
    };
    if !matches!(key.kind, Lex::Word | Lex::Quoted) {
        return false;
    }
    if Signature::begin(probe.text, key, &mut Vec::new()).is_some() {
        return true;
    }
    let Ok(Some(next)) = probe.next() else {
        return false;
    };
    if matches!(next.kind, Lex::Op(_)) {
        return true;
    }
    if cast_head(key, next, &mut probe).is_some() {
        return true;
    }
    let spelling = &probe.text[key.start..key.end];
    next.kind == Lex::Word
        && spelling.ends_with(':')
        && matches!(probe.next(), Ok(Some(t)) if t.kind == Lex::Op(Operator::Assign))
}

fn name_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

// Native words may contain commas, colons, pipes and parentheses. Split them
// only while reading a declaration, leaving the native lexer unchanged.
struct Signature<'a, 'e> {
    cursor: Lexer<'a>,
    events: &'e mut Vec<Event>,
    recovery: Option<Resume<'a>>,
}

struct Resume<'a> {
    cursor: Lexer<'a>,
    checkpoint: usize,
    in_parameter: bool,
}

impl<'a, 'e> Signature<'a, 'e> {
    // Stop at the opening parenthesis so recovery can recognize a sibling
    // declaration without descending into its parameter list.
    fn begin(source: &'a str, keyword: Lexeme, events: &'e mut Vec<Event>) -> Option<Self> {
        let kind = match &source[keyword.start..keyword.end] {
            "scripted_trigger" => Kind::ScriptedTrigger,
            "scripted_effect" => Kind::ScriptedEffect,
            _ => return None,
        };

        // A native key can contain a whole parenthesized word and a suffix.
        let cursor = Lexer::new(source, keyword.end, keyword.line);
        let mut probe = cursor;
        if let Ok(Some(key)) = probe.next()
            && key.kind == Lex::Word
            && source[key.start..key.end].contains(')')
            && matches!(probe.next(), Ok(Some(t)) if matches!(t.kind, Lex::Op(_)))
        {
            return None;
        }

        let checkpoint = events.len();
        events.push(Event::Start(Kind::Function, keyword.start));
        events.push(Event::Token(kind, keyword.start..keyword.end));
        let mut signature = Signature {
            cursor,
            recovery: None,
            events,
        };
        // A name and a comparison alone can still be native script.
        if signature.name().is_none()
            || (signature.skip_to(b'<') && signature.scopes(Kind::ScopeList).is_none())
            || !signature.skip_to(b'(')
        {
            signature.events.truncate(checkpoint);
            return None;
        }

        Some(signature)
    }

    // A new line can start either a parameter or the next item. Remember
    // the first plausible item until a closing parenthesis settles it.
    fn remember_item(&mut self, in_parameter: bool) {
        let line = self.cursor.line;
        self.cursor.skip_trivia();
        if self.recovery.is_none() && self.cursor.line > line && starts_item(self.cursor) {
            self.recovery = Some(Resume {
                cursor: self.cursor,
                checkpoint: self.events.len(),
                in_parameter,
            });
        }
    }

    fn skip_to(&mut self, byte: u8) -> bool {
        self.cursor.skip_trivia() == Some(byte)
    }

    fn take(&mut self, byte: u8, kind: Kind) -> bool {
        if !self.skip_to(byte) {
            return false;
        }
        let start = self.cursor.pos;
        self.cursor.pos += 1;
        self.events.push(Event::Token(kind, start..self.cursor.pos));
        true
    }

    fn name(&mut self) -> Option<()> {
        self.cursor.skip_trivia();
        let start = self.cursor.pos;
        let rest = &self.cursor.text[start..];
        let len = rest.find(|ch| !name_char(ch)).unwrap_or(rest.len());
        if len == 0 {
            return None;
        }
        self.cursor.pos += len;
        self.events
            .push(Event::Token(Kind::Name, start..self.cursor.pos));
        Some(())
    }

    fn node(&mut self, kind: Kind, parse: impl FnOnce(&mut Self) -> Option<()>) -> Option<()> {
        self.cursor.skip_trivia();
        let checkpoint = self.events.len();
        self.events.push(Event::Start(kind, self.cursor.pos));
        let result = parse(self);
        if self.events.len() == checkpoint + 1 {
            self.events.pop();
        } else {
            self.events.push(Event::Finish);
        }
        result
    }

    fn scopes(&mut self, kind: Kind) -> Option<()> {
        self.node(kind, |s| {
            s.take(b'<', Kind::LAngle);
            let mut first = true;
            loop {
                s.node(Kind::ScopeSlot, |s| s.scope_slot(first))?;
                if !s.take(b',', Kind::Comma) {
                    break;
                }
                first = false;
            }
            s.take(b'>', Kind::RAngle).then_some(())
        })
    }

    fn scope_slot(&mut self, first: bool) -> Option<()> {
        let before = self.cursor;
        self.name()?;
        if !self.take(b':', Kind::Colon) {
            if !first {
                return None;
            }
            // The first word belongs to the union when THIS is implicit.
            self.cursor = before;
            self.events.pop();
        }
        self.node(Kind::ScopeUnion, |s| {
            s.name()?;
            while s.take(b'|', Kind::Pipe) {
                s.name()?;
            }
            Some(())
        })
    }

    fn parameters(&mut self) -> Option<()> {
        self.node(Kind::ParameterList, |s| {
            s.take(b'(', Kind::LParen);
            loop {
                s.remember_item(false);
                if s.skip_to(b')') {
                    break;
                }
                let before = s.cursor;
                let checkpoint = s.events.len();
                let valid = s.node(Kind::Parameter, Self::parameter).is_some();
                if valid && s.take(b',', Kind::Comma) {
                    continue;
                }
                if valid && s.skip_to(b')') {
                    break;
                }

                // An entry after an unclosed list can look like a parameter
                // with a default. Give it back when there is no delimiter.
                if let Some(resume) = s.recovery.take() {
                    s.cursor = resume.cursor;
                    s.events.truncate(resume.checkpoint);
                    if resume.in_parameter {
                        s.events.push(Event::Finish);
                    }
                } else if !s.skip_to(b'{') && !starts_item(s.cursor) && starts_item(before) {
                    s.cursor = before;
                    s.events.truncate(checkpoint);
                }
                let end = signature_end(s.events);
                s.events.push(Event::Start(Kind::MissingRParen, end));
                s.events.push(Event::Finish);
                return None;
            }
            s.take(b')', Kind::RParen);
            Some(())
        })
    }

    fn parameter(&mut self) -> Option<()> {
        self.name()?;
        self.take(b'?', Kind::Question);
        if self.take(b':', Kind::Colon) {
            self.remember_item(true);
            self.node(Kind::Type, |s| {
                s.name()?;
                if s.skip_to(b'<') {
                    s.scopes(Kind::TypeArguments)?;
                }
                Some(())
            })?;
        }
        if self.take(b'=', Kind::Operator) {
            self.remember_item(true);
            if self.skip_to(b'{') {
                self.block_default()?;
            } else {
                self.node(Kind::Scalar, Self::default_value)?;
            }
        }
        Some(())
    }

    // Bound the ordinary parser to this block. Its opening brace keeps
    // top-level declarations out, including further function signatures.
    fn block_default(&mut self) -> Option<()> {
        let mut end = self.cursor;
        let mut depth = 0;
        loop {
            match end.next().ok()??.kind {
                Lex::Open => depth += 1,
                Lex::Close => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        let mut next = end;
        if !matches!(next.skip_trivia(), Some(b',' | b')')) {
            return None;
        }
        let mut block = self.cursor;
        block.text = &block.text[..end.pos];
        let result = super::parse_level(block, super::Mode::Augmented).ok()?;
        if !result.diagnostics.is_empty() || result.failure.is_some() {
            return None;
        }
        self.events.extend(result.events);
        self.cursor = end;
        Some(())
    }

    fn default_value(&mut self) -> Option<()> {
        let start = self.cursor.pos;
        let rest = &self.cursor.text[start..];
        if rest.starts_with('"') || super::math_open(rest.as_bytes()) {
            let value = self.cursor.next().ok()??;
            let kind = if value.kind == Lex::Quoted {
                Kind::Quoted
            } else {
                Kind::NativeMath
            };
            self.events.push(Event::Token(kind, start..value.end));
        } else {
            let len = rest
                .bytes()
                .take_while(|&b| CLASS[b as usize] & TERMINATOR == 0 && !matches!(b, b',' | b')'))
                .count();
            if len == 0 {
                return None;
            }
            self.cursor.pos += len;
            self.events
                .push(Event::Token(Kind::Word, start..self.cursor.pos));
        }
        Some(())
    }
}
