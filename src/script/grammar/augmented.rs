//! Augmented item heads. Resume the ordinary item parser at the opening brace.
use super::{
    CLASS, Event, Failure, Kind, Lex, Lexeme, Lexer, Operator, Parser, Repair, TERMINATOR,
    TapeDiagnostic,
};

impl Parser<'_> {
    pub(super) fn scope_cast(&mut self, key: Lexeme, keyword: Lexeme) -> Result<bool, Failure> {
        if key.kind != Lex::Word
            || &self.source[keyword.start..keyword.end] != "as"
            || self.source[key.start..key.end].ends_with(':')
        {
            return Ok(false);
        }

        // Probe on a copy so that a native sequence like `from as country = yes`
        // leaves both the lexer and any replayed tokens untouched.
        let mut probe = Lexer::new(self.level().lexer.text, keyword.end, keyword.line);
        let mut next = || probe.next().ok().flatten();
        let Some(first) = next() else {
            return Ok(false);
        };
        let (name, operator) = if first.kind == Lex::Word
            && self.source[first.start..first.end].chars().all(name_char)
        {
            (Some(first), next())
        } else {
            (None, Some(first))
        };
        let Some(op) = operator.filter(|t| t.kind == Lex::Op(Operator::Assign)) else {
            return Ok(false);
        };
        let Some(open) = next().filter(|t| t.kind == Lex::Open) else {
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
        let kind = match &self.source[keyword.start..keyword.end] {
            "scripted_trigger" => Kind::ScriptedTrigger,
            "scripted_effect" => Kind::ScriptedEffect,
            _ => return Ok(false),
        };

        let checkpoint = self.events.len();
        self.start(Kind::Function, keyword.start);
        self.leaf(kind, keyword);
        let mut signature = Signature {
            cursor: Lexer::new(self.source, keyword.end, keyword.line),
            events: &mut self.events,
        };
        // A name and a comparison alone can still be native script.
        if signature.name().is_none()
            || (signature.at(b'<') && signature.scopes(Kind::ScopeList).is_none())
            || !signature.at(b'(')
        {
            self.events.truncate(checkpoint);
            return Ok(false);
        }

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

fn starts_entry(mut probe: Lexer<'_>) -> bool {
    let Ok(Some(key)) = probe.next() else {
        return false;
    };
    if !matches!(key.kind, Lex::Word | Lex::Quoted) {
        return false;
    }
    let Ok(Some(next)) = probe.next() else {
        return false;
    };
    if matches!(next.kind, Lex::Op(_)) {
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
}

impl Signature<'_, '_> {
    fn at(&mut self, byte: u8) -> bool {
        self.cursor.skip_trivia() == Some(byte)
    }

    fn take(&mut self, byte: u8, kind: Kind) -> bool {
        if !self.at(byte) {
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
            while !s.at(b')') {
                let before = s.cursor;
                let checkpoint = s.events.len();
                let valid = s.node(Kind::Parameter, Self::parameter).is_some();
                if valid && s.take(b',', Kind::Comma) {
                    continue;
                }
                if valid && s.at(b')') {
                    break;
                }

                // An entry after an unclosed list can look like a parameter
                // with a default. Give it back when there is no delimiter.
                if starts_entry(before) {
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
            self.node(Kind::Type, |s| {
                s.name()?;
                if s.at(b'<') {
                    s.scopes(Kind::TypeArguments)?;
                }
                Some(())
            })?;
        }
        if self.take(b'=', Kind::Operator) {
            self.node(Kind::Scalar, Self::default_value)?;
        }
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
