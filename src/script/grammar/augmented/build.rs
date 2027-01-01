//! Build-time heads and values. Braced bodies use the ordinary container stack.
use super::super::{
    Body, Event, Failure, Kind, Lex, Lexeme, Lexer, MAX_NESTING_DEPTH, Parser, Repair,
    TapeDiagnostic, is_param_name,
};
use super::{Cursor, name_char, signature_end};
use std::ops::Range;

enum Tail {
    Complete,
    Body(Body),
}

impl<'a> Parser<'a> {
    fn cursor(&mut self, first: Lexeme) -> Cursor<'a, '_> {
        let text = self.level().lexer.text;
        Cursor {
            cursor: Lexer::new(text, first.start, first.line),
            events: &mut self.events,
            recovery: None,
        }
    }

    pub(in super::super) fn in_arguments(&self) -> bool {
        self.containers.len() > self.level_containers()
            && self
                .containers
                .last()
                .is_some_and(|open| open.body == Body::Arguments)
    }

    pub(in super::super) fn check_argument(&mut self, first: Lexeme) {
        if first.kind == Lex::Word
            && self.source[first.start..first.end].chars().all(name_char)
            && matches!(self.level().following(), Ok(Some(t)) if t.kind == Lex::Op(super::Operator::Assign))
        {
            return;
        }
        self.start(Kind::Error, first.start);
        self.events.push(Event::Finish);
        self.diagnostics.push(TapeDiagnostic {
            kind: Repair::UnexpectedToken,
            span: first.start..first.end,
        });
    }

    fn resume(&mut self, lexer: Lexer<'a>) {
        let level = self.level();
        level.lexer = lexer;
        level.replay_len = 0;
    }

    pub(in super::super) fn build_item(&mut self, first: Lexeme) -> Result<bool, Failure> {
        if first.kind != Lex::Word {
            return Ok(false);
        }
        let module = self.depth() == 0;
        let checkpoint = self.events.len();
        let mut head = self.cursor(first);
        let before = head.cursor;
        if let Some(kind) = head.form(first) {
            let result = head.header(kind, module);
            let lexer = head.cursor;
            self.mark_sibling(first, checkpoint);
            self.resume(lexer);
            self.finish_head(first.start..first.end, result)?;
            return Ok(true);
        }
        self.events.truncate(checkpoint);
        let word = &self.source[first.start..first.end];
        if (word.ends_with(')') || word.starts_with('$')) && super::starts_item(before) {
            return Ok(false);
        }
        Ok(self.build_value(first))
    }

    pub(in super::super) fn build_value(&mut self, first: Lexeme) -> bool {
        if first.kind != Lex::Word || !self.source[first.start..].starts_with(['$', '(']) {
            return false;
        }
        let checkpoint = self.events.len();
        let mut value = self.cursor(first);
        let valid = if value.skip_to(b'(') {
            value.group()
        } else {
            value.reference()
        };
        let lexer = value.cursor;
        if valid.is_none() || lexer.pos < first.end {
            self.events.truncate(checkpoint);
            return false;
        }
        self.resume(lexer);
        true
    }

    fn finish_head(&mut self, first: Range<usize>, result: Option<Tail>) -> Result<(), Failure> {
        if let Some(Tail::Body(body)) = result {
            let mut lexer = self.level().lexer;
            if lexer.skip_trivia() == Some(b'{') {
                let open = lexer.next()?.expect("opening brace");
                self.resume(lexer);
                return self.open_body(body, true, None, first, open);
            }
        }
        if !matches!(result, Some(Tail::Complete)) {
            let end = signature_end(&self.events);
            self.start(Kind::Error, end);
            self.events.push(Event::Finish);
            self.diagnostics.push(TapeDiagnostic {
                kind: Repair::UnexpectedToken,
                span: first.start..end,
            });
        }
        self.events.push(Event::Finish);
        Ok(())
    }

    pub(in super::super) fn after_body(
        &mut self,
        body: Body,
        anchor: Range<usize>,
    ) -> Result<(), Failure> {
        if body == Body::Collection {
            return self.finish_head(anchor, Some(Tail::Body(Body::Build)));
        }
        let mut probe = self.level().lexer;
        let branch = probe.next().ok().flatten().and_then(|first| {
            let kinds = match &probe.text[first.start..first.end] {
                "else_if" => (Kind::ElseIf, Kind::ElseIfKeyword, Body::ElseIf),
                "else" => (Kind::Else, Kind::ElseKeyword, Body::Else),
                _ => return None,
            };
            (probe.skip_trivia() == Some(b'!') && !probe.text[probe.pos..].starts_with("!="))
                .then_some((first, kinds))
        });
        let Some((first, (kind, keyword, next))) = branch else {
            self.events.push(Event::Finish);
            return Ok(());
        };
        self.start(kind, first.start);
        self.leaf(keyword, first);
        let mut branch = self.cursor(first);
        branch.cursor = probe;
        branch.take(b'!', Kind::Bang);
        let valid = next == Body::Else || branch.expression().is_some();
        let mut lexer = branch.cursor;
        let complete = valid && lexer.skip_trivia() == Some(b'{');
        self.resume(lexer);
        self.finish_head(first.start..first.end, complete.then_some(Tail::Body(next)))?;
        if !complete {
            self.events.push(Event::Finish);
        }
        Ok(())
    }
}

impl Cursor<'_, '_> {
    fn rest(&self) -> &str {
        &self.cursor.text[self.cursor.pos..]
    }

    fn eat(&mut self, spelling: &str, kind: Kind) -> bool {
        self.cursor.skip_trivia();
        if !self.rest().starts_with(spelling) {
            return false;
        }
        self.emit(kind, spelling.len());
        true
    }

    fn emit(&mut self, kind: Kind, len: usize) {
        let start = self.cursor.pos;
        self.cursor.pos += len;
        self.events.push(Event::Token(kind, start..self.cursor.pos));
    }

    fn keyword(&mut self, word: &str) -> bool {
        self.cursor.skip_trivia();
        self.rest()
            .strip_prefix(word)
            .is_some_and(|tail| !tail.starts_with(name_char))
    }

    pub(super) fn word(&mut self, kind: Kind) -> Option<()> {
        self.cursor.skip_trivia();
        let len = self
            .rest()
            .find(|ch| !name_char(ch))
            .unwrap_or(self.rest().len());
        if len == 0 {
            return None;
        }
        self.emit(kind, len);
        Some(())
    }

    fn variable(&mut self) -> Option<()> {
        self.node(Kind::Variable, |s| {
            s.take(b'$', Kind::Dollar).then_some(())?;
            s.name()?;
            (!s.rest().starts_with('$')).then_some(())
        })
    }

    fn reference(&mut self) -> Option<()> {
        self.node(Kind::Reference, |s| {
            s.variable()?;
            loop {
                let before = s.cursor;
                if !s.skip_to(b'.') || s.rest().starts_with("..") {
                    s.cursor = before;
                    return Some(());
                }
                s.take(b'.', Kind::Dot);
                s.name()?;
            }
        })
    }

    fn label(&mut self) -> Option<()> {
        self.node(Kind::Label, |s| {
            if s.skip_to(b'$') {
                s.reference()?;
            } else {
                let word = s.cursor.next().ok()??;
                let text = &s.cursor.text[word.start..word.end];
                let len = text.find(':').unwrap_or(text.len());
                if len == 0 {
                    return None;
                }
                s.cursor.pos = word.start + len;
                s.events
                    .push(Event::Token(Kind::Word, word.start..s.cursor.pos));
            }
            (s.skip_to(b':') && !s.rest().starts_with("::")).then_some(())
        })?;
        self.take(b':', Kind::Colon).then_some(())
    }

    // Probe the complete head before treating a native word as a keyword or path.
    fn form(&mut self, first: Lexeme) -> Option<Kind> {
        let before = self.cursor;
        let checkpoint = self.events.len();
        if self.keyword("pub") {
            self.word(Kind::Pub)?;
        }
        if self.keyword("macro") {
            self.word(Kind::MacroKeyword)?;
            if self.take(b'!', Kind::Bang) && self.name().is_some() && self.skip_to(b'(') {
                self.events
                    .insert(checkpoint, Event::Start(Kind::Macro, before.pos));
                return Some(Kind::Macro);
            }
        }
        self.cursor = before;
        self.events.truncate(checkpoint);
        let labeled = self.label().is_some();
        if !labeled {
            self.cursor = before;
            self.events.truncate(checkpoint);
        }
        let mut qualified = false;
        self.node(Kind::Path, |s| {
            s.name()?;
            while s.eat("::", Kind::PathSeparator) {
                qualified = true;
                s.name()?;
            }
            Some(())
        })?;
        if !self.skip_to(b'!') || self.rest().starts_with("!=") {
            return None;
        }
        let control = match &self.cursor.text[first.start..first.end] {
            "for" => Some((Kind::Loop, Kind::ForKeyword)),
            "if" => Some((Kind::Conditional, Kind::IfKeyword)),
            "break" => Some((Kind::Break, Kind::ControlKeyword)),
            "continue" => Some((Kind::Continue, Kind::ControlKeyword)),
            _ => None,
        };
        let kind = if let Some((kind, keyword)) = control.filter(|_| !labeled && !qualified) {
            self.cursor = before;
            self.events.truncate(checkpoint);
            self.word(keyword)?;
            kind
        } else {
            Kind::MacroCall
        };
        self.events
            .insert(checkpoint, Event::Start(kind, before.pos));
        self.take(b'!', Kind::Bang);
        Some(kind)
    }

    fn header(&mut self, kind: Kind, module: bool) -> Option<Tail> {
        match kind {
            Kind::Macro => {
                module.then_some(())?;
                self.node(Kind::ParameterList, Self::macro_parameters)?;
                Some(Tail::Body(Body::Build))
            }
            Kind::MacroCall => {
                self.take(b'=', Kind::Operator).then_some(())?;
                if self.skip_to(b'{') {
                    return Some(Tail::Body(Body::Arguments));
                }
                self.value(Self::call_scalar)?;
                Some(Tail::Complete)
            }
            Kind::Loop => self.loop_head().map(Tail::Body),
            Kind::Conditional => {
                self.expression()?;
                Some(Tail::Body(Body::Conditional))
            }
            Kind::Break | Kind::Continue => Some(Tail::Complete),
            _ => unreachable!(),
        }
    }

    fn macro_parameters(&mut self) -> Option<()> {
        self.take(b'(', Kind::LParen);
        while !self.skip_to(b')') {
            self.node(Kind::MacroParameter, |s| {
                s.variable()?;
                if s.take(b'=', Kind::Operator) {
                    if s.skip_to(b'{') {
                        s.block_default()?;
                    } else {
                        s.value(Self::default_value)?;
                    }
                }
                Some(())
            })?;
            if !self.take(b',', Kind::Comma) {
                break;
            }
        }
        self.take(b')', Kind::RParen).then_some(())
    }

    fn call_scalar(&mut self) -> Option<()> {
        let mut probe = self.cursor;
        let token = probe.next().ok()??;
        let kind = match token.kind {
            Lex::Word => Kind::Word,
            Lex::Quoted => Kind::Quoted,
            Lex::Math => Kind::NativeMath,
            _ => return None,
        };
        self.cursor = probe;
        self.events.push(Event::Token(kind, token.start..token.end));
        Some(())
    }

    fn value(&mut self, scalar: fn(&mut Self) -> Option<()>) -> Option<()> {
        if self.skip_to(b'(') {
            return self.group();
        }
        if self.skip_to(b'$') {
            // Use this value's scalar boundaries. A parameter default ends at
            // a comma or closing parenthesis, while a call can include both.
            let before = self.cursor;
            let checkpoint = self.events.len();
            self.node(Kind::Scalar, scalar)?;
            if native_parameter(&before.text[before.pos..self.cursor.pos]) {
                return Some(());
            }
            self.events.truncate(checkpoint);
            self.cursor = before;
            return self.reference();
        }
        if super::starts_item(self.cursor) || self.starts_item() {
            return None;
        }
        self.node(Kind::Scalar, scalar)
    }

    fn starts_item(&self) -> bool {
        let mut probe = self.cursor;
        let Ok(Some(first)) = probe.next() else {
            return false;
        };
        if !matches!(first.kind, Lex::Word | Lex::Quoted) {
            return false;
        }
        let next = probe.skip_trivia();
        if next == Some(b'=') {
            return !probe.text[first.start..first.end].ends_with("..")
                && !probe.text[probe.pos..].starts_with("==");
        }
        if next != Some(b'!')
            && next != Some(b':')
            && !probe.text[first.start..first.end].contains(':')
        {
            return false;
        }
        let mut head = Cursor {
            cursor: self.cursor,
            events: &mut Vec::new(),
            recovery: None,
        };
        head.form(first).is_some()
    }

    fn binding(&mut self) -> Option<()> {
        self.node(Kind::Binding, |s| {
            if s.take(b'_', Kind::Discard) {
                Some(())
            } else {
                s.variable()
            }
        })
    }

    fn loop_head(&mut self) -> Option<Body> {
        self.binding()?;
        if self.take(b',', Kind::Comma) {
            self.binding()?;
        }
        (self.keyword("in") && self.eat("in", Kind::InKeyword)).then_some(())?;
        if self.skip_to(b'{') {
            return Some(Body::Collection);
        }
        let start = self.cursor.pos;
        let checkpoint = self.events.len();
        self.expression()?;
        if self.eat("..=", Kind::InclusiveRange) || self.eat("..", Kind::ExclusiveRange) {
            self.events
                .insert(checkpoint, Event::Start(Kind::Range, start));
            let result = self.expression();
            self.events.push(Event::Finish);
            result?;
        } else if !matches!(self.events[checkpoint], Event::Start(Kind::Reference, _)) {
            return None;
        }
        Some(Body::Build)
    }
}

fn native_parameter(word: &str) -> bool {
    let Some((parameter, _)) = word.strip_prefix('$').and_then(|s| s.split_once('$')) else {
        return false;
    };
    let name = parameter
        .split_once('|')
        .map_or(parameter, |(name, _)| name);
    is_param_name(name)
}

// Keep grouping and negation on an explicit stack, just like script blocks.
enum Pending {
    Group,
    Not,
    Binary(u8),
}

impl Cursor<'_, '_> {
    fn group(&mut self) -> Option<()> {
        self.node(Kind::Parenthesized, |s| {
            s.take(b'(', Kind::LParen);
            s.expression()?;
            s.take(b')', Kind::RParen).then_some(())
        })
    }

    fn expression(&mut self) -> Option<()> {
        self.cursor.skip_trivia();
        let start = self.cursor.pos;
        let checkpoint = self.events.len();
        let result = self.parse_expression();
        if result.is_none() {
            let end = self.cursor.pos;
            self.events.truncate(checkpoint);
            if start < end {
                self.events.push(Event::Token(Kind::Unknown, start..end));
            }
        }
        result
    }

    fn parse_expression(&mut self) -> Option<()> {
        let mut stack = Vec::new();
        let mut count = 0;
        loop {
            self.cursor.skip_trivia();
            let mut left = self.events.len();
            let start = self.cursor.pos;
            count += 1;
            if count > MAX_NESTING_DEPTH {
                return None;
            }
            if self.take(b'(', Kind::LParen) {
                stack.push((Pending::Group, left, start));
                continue;
            }
            if self.take(b'!', Kind::Bang) {
                stack.push((Pending::Not, left, start));
                continue;
            }
            self.operand()?;
            loop {
                self.cursor.skip_trivia();
                let op = [
                    ("||", 1),
                    ("&&", 2),
                    ("==", 3),
                    ("!=", 3),
                    ("<=", 3),
                    (">=", 3),
                    ("<", 3),
                    (">", 3),
                ]
                .into_iter()
                .find(|(op, _)| self.rest().starts_with(op));
                let close = self.rest().starts_with(')');
                let reduce = match stack.last() {
                    Some((Pending::Group, ..)) => close,
                    Some((Pending::Not, ..)) => true,
                    Some((Pending::Binary(p), ..)) => op.is_none_or(|(_, next)| next <= *p),
                    None => false,
                };
                if reduce {
                    let (pending, index, at) = stack.pop()?;
                    let kind = match pending {
                        Pending::Group => {
                            self.take(b')', Kind::RParen);
                            Kind::Parenthesized
                        }
                        Pending::Not => Kind::UnaryExpression,
                        Pending::Binary(_) => Kind::BinaryExpression,
                    };
                    self.events.insert(index, Event::Start(kind, at));
                    self.events.push(Event::Finish);
                    left = index;
                } else if let Some((op, precedence)) = op {
                    let Event::Start(_, at) = self.events[left] else {
                        unreachable!()
                    };
                    stack.push((Pending::Binary(precedence), left, at));
                    self.emit(Kind::Operator, op.len());
                    break;
                } else {
                    return stack.is_empty().then_some(());
                }
            }
        }
    }

    fn operand(&mut self) -> Option<()> {
        if self.starts_item() {
            return None;
        }
        let mut probe = self.cursor;
        let token = probe.next().ok()??;
        let (kind, end) = match token.kind {
            Lex::Quoted => (Kind::Quoted, token.end),
            Lex::Word => {
                let word = &self.cursor.text[token.start..token.end];
                let len = ["..", "&&", "||", "(", ")", ","]
                    .into_iter()
                    .filter_map(|separator| word.find(separator))
                    .min()
                    .unwrap_or(word.len());
                if len == 0 {
                    return None;
                }
                if word.starts_with('$') && !native_parameter(&word[..len]) {
                    return self.reference();
                }
                (Kind::Word, token.start + len)
            }
            _ => return None,
        };
        self.events.push(Event::Start(Kind::Scalar, token.start));
        self.events.push(Event::Token(kind, token.start..end));
        self.events.push(Event::Finish);
        self.cursor.pos = end;
        self.cursor.line = probe.line;
        Some(())
    }
}
