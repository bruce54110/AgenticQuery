use serde_json::json;

use super::error::ModelSpecError;
use super::expr::{
    AggFunc, BinaryOp, ColumnNamespace, Expr, ExprSummary, ExpressionKind, ParsedExpression,
};

pub(crate) const MAX_EXPR_BYTES: usize = 16_384;
pub(crate) const MAX_TOKENS: usize = 4_096;
pub(crate) const MAX_DEPTH: u32 = 64;

const FORBIDDEN_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "WITH",
    "HAVING",
    "OVER",
    "ORDER",
    "GROUP",
    "LIMIT",
    "OFFSET",
    "BETWEEN",
    "CAST",
    "EXISTS",
    "INSERT",
    "UPDATE",
    "DELETE",
    "DROP",
    "CREATE",
    "ALTER",
    "TRUNCATE",
    "MERGE",
    "TABLE",
    "VALUES",
    "INTO",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kw {
    And,
    Or,
    Not,
    In,
    Is,
    Null,
    True,
    False,
    Case,
    When,
    Then,
    Else,
    End,
    Filter,
    Where,
    Distinct,
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Kw(Kw),
    Number(String),
    Text(String),
    Star,
    Plus,
    Minus,
    Slash,
    Percent,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    LParen,
    RParen,
    Comma,
    Dot,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    pos: usize,
}

fn kw_from_upper(upper: &str) -> Option<Kw> {
    Some(match upper {
        "AND" => Kw::And,
        "OR" => Kw::Or,
        "NOT" => Kw::Not,
        "IN" => Kw::In,
        "IS" => Kw::Is,
        "NULL" => Kw::Null,
        "TRUE" => Kw::True,
        "FALSE" => Kw::False,
        "CASE" => Kw::Case,
        "WHEN" => Kw::When,
        "THEN" => Kw::Then,
        "ELSE" => Kw::Else,
        "END" => Kw::End,
        "FILTER" => Kw::Filter,
        "WHERE" => Kw::Where,
        "DISTINCT" => Kw::Distinct,
        _ => return None,
    })
}

fn syntax_limit(message: &str) -> ModelSpecError {
    ModelSpecError::syntax(message, json!({ "reason": "limit_exceeded" }))
}

fn syntax_at(pos: usize, message: impl Into<String>) -> ModelSpecError {
    ModelSpecError::syntax(message, json!({ "position": pos }))
}

fn syntax_reason(pos: usize, reason: &str, message: impl Into<String>) -> ModelSpecError {
    ModelSpecError::syntax(message, json!({ "reason": reason, "position": pos }))
}

fn unsupported_at(pos: usize, construct: &str, message: impl Into<String>) -> ModelSpecError {
    ModelSpecError::unsupported(message, construct, json!({ "position": pos }))
}

fn char_at(input: &str, i: usize) -> Option<char> {
    input.get(i..)?.chars().next()
}

fn scan_text_literal(input: &str, start: usize) -> Result<(TokenKind, usize), ModelSpecError> {
    let mut i = start + 1;
    let mut buf = String::new();
    while let Some(c) = char_at(input, i) {
        if c == '\'' {
            if char_at(input, i + 1) == Some('\'') {
                buf.push('\'');
                i += 2;
            } else {
                return Ok((TokenKind::Text(buf), i + 1));
            }
        } else {
            buf.push(c);
            i += c.len_utf8();
        }
    }
    Err(syntax_at(start, "unterminated string literal"))
}

fn scan_number_token(input: &str, start: usize) -> Result<(TokenKind, usize), ModelSpecError> {
    let mut i = start;
    while char_at(input, i).is_some_and(|c| c.is_ascii_digit()) {
        i += 1;
    }
    if char_at(input, i) == Some('.') {
        i += 1;
        if !char_at(input, i).is_some_and(|c| c.is_ascii_digit()) {
            return Err(syntax_reason(
                start,
                "invalid_number",
                "fractional digits required after decimal point",
            ));
        }
        while char_at(input, i).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
        }
    }
    if char_at(input, i).is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '.') {
        return Err(syntax_reason(
            start,
            "invalid_number",
            "invalid character following number literal",
        ));
    }
    Ok((TokenKind::Number(input[start..i].to_string()), i))
}

fn scan_word_token(input: &str, start: usize) -> Result<(TokenKind, usize), ModelSpecError> {
    let mut i = start;
    while char_at(input, i).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
        i += 1;
    }
    if i - start > 128 {
        return Err(syntax_limit("identifier exceeds 128 character limit"));
    }
    let word = &input[start..i];
    let upper = word.to_ascii_uppercase();
    if FORBIDDEN_KEYWORDS.contains(&upper.as_str()) {
        return Err(unsupported_at(
            start,
            &upper,
            format!("disallowed SQL keyword `{upper}`"),
        ));
    }
    if let Some(kw) = kw_from_upper(&upper) {
        Ok((TokenKind::Kw(kw), i))
    } else {
        Ok((TokenKind::Ident(word.to_string()), i))
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, ModelSpecError> {
    if input.len() > MAX_EXPR_BYTES {
        return Err(syntax_limit("expression exceeds 16 KiB byte limit"));
    }
    if input.trim().is_empty() {
        return Err(ModelSpecError::syntax(
            "expression must not be empty",
            json!({ "reason": "empty_expression", "position": 0 }),
        ));
    }

    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0usize;
    while i < input.len() {
        let Some(ch) = char_at(input, i) else { break };
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        let pos = i;
        let (kind, next_i) = match ch {
            '\'' => scan_text_literal(input, i)?,
            '0'..='9' => scan_number_token(input, i)?,
            _ if ch.is_ascii_alphabetic() || ch == '_' => scan_word_token(input, i)?,
            _ => scan_symbol_token(input, i)?,
        };
        tokens.push(Token { kind, pos });
        i = next_i;
        if tokens.len() > MAX_TOKENS {
            return Err(syntax_limit("expression exceeds maximum token count"));
        }
    }
    tokens.push(Token {
        kind: TokenKind::Eof,
        pos: input.len(),
    });
    Ok(tokens)
}

fn scan_symbol_token(input: &str, i: usize) -> Result<(TokenKind, usize), ModelSpecError> {
    let pos = i;
    let ch = input[i..].chars().next().unwrap_or('\0');
    let two_char = char_at(input, i + 1);
    match ch {
        '+' => Ok((TokenKind::Plus, i + 1)),
        '-' if two_char == Some('-') => {
            Err(unsupported_at(pos, "--", "SQL comments are not allowed"))
        }
        '-' => Ok((TokenKind::Minus, i + 1)),
        '*' if two_char == Some('/') => {
            Err(unsupported_at(pos, "*/", "SQL comments are not allowed"))
        }
        '*' => Ok((TokenKind::Star, i + 1)),
        '/' if two_char == Some('*') => {
            Err(unsupported_at(pos, "/*", "SQL comments are not allowed"))
        }
        '/' => Ok((TokenKind::Slash, i + 1)),
        '%' => Ok((TokenKind::Percent, i + 1)),
        '(' => Ok((TokenKind::LParen, i + 1)),
        ')' => Ok((TokenKind::RParen, i + 1)),
        ',' => Ok((TokenKind::Comma, i + 1)),
        '.' => Ok((TokenKind::Dot, i + 1)),
        '=' => Ok((TokenKind::Eq, i + 1)),
        '!' if two_char == Some('=') => Ok((TokenKind::Ne, i + 2)),
        '<' if two_char == Some('=') => Ok((TokenKind::Lte, i + 2)),
        '<' if two_char == Some('>') => Ok((TokenKind::Ne, i + 2)),
        '<' => Ok((TokenKind::Lt, i + 1)),
        '>' if two_char == Some('=') => Ok((TokenKind::Gte, i + 2)),
        '>' => Ok((TokenKind::Gt, i + 1)),
        ';' | '"' | '`' | '[' | ']' | '{' | '}' | '?' | '$' | '@' | '#' => Err(unsupported_at(
            pos,
            &ch.to_string(),
            format!("disallowed character `{ch}`"),
        )),
        ':' if two_char == Some(':') => Err(unsupported_at(
            pos,
            "::",
            "cast operator `::` is not allowed",
        )),
        _ => Err(syntax_at(
            pos,
            format!("unexpected character `{ch}` in expression"),
        )),
    }
}

fn contains_aggregate(expr: &Expr) -> bool {
    let mut stack = vec![expr];
    while let Some(node) = stack.pop() {
        match node {
            Expr::Agg { .. } => return true,
            Expr::UnaryNeg(c) | Expr::Not(c) | Expr::IsNull { expr: c, .. } => stack.push(c),
            Expr::Binary { left, right, .. }
            | Expr::Coalesce(left, right)
            | Expr::NullIf(left, right) => {
                stack.push(left);
                stack.push(right);
            }
            Expr::InList {
                expr: inner, items, ..
            } => {
                stack.push(inner);
                stack.extend(items.iter());
            }
            Expr::CaseWhen { arms, else_expr } => {
                for (c, v) in arms {
                    stack.push(c);
                    stack.push(v);
                }
                if let Some(e) = else_expr {
                    stack.push(e);
                }
            }
            Expr::Column { .. }
            | Expr::Number { .. }
            | Expr::Text(_)
            | Expr::Bool(_)
            | Expr::Null => {}
        }
    }
    false
}

fn ast_depth(expr: &Expr) -> usize {
    let mut max_depth = 0usize;
    let mut stack = vec![(expr, 1usize)];
    while let Some((node, d)) = stack.pop() {
        if d > max_depth {
            max_depth = d;
        }
        match node {
            Expr::UnaryNeg(c) | Expr::Not(c) | Expr::IsNull { expr: c, .. } => {
                stack.push((c, d + 1))
            }
            Expr::Binary { left, right, .. }
            | Expr::Coalesce(left, right)
            | Expr::NullIf(left, right) => {
                stack.push((left, d + 1));
                stack.push((right, d + 1));
            }
            Expr::InList {
                expr: inner, items, ..
            } => {
                stack.push((inner, d + 1));
                for i in items {
                    stack.push((i, d + 1));
                }
            }
            Expr::CaseWhen { arms, else_expr } => {
                for (c, v) in arms {
                    stack.push((c, d + 1));
                    stack.push((v, d + 1));
                }
                if let Some(e) = else_expr {
                    stack.push((e, d + 1));
                }
            }
            Expr::Agg { arg, filter, .. } => {
                if let Some(a) = arg {
                    stack.push((a, d + 1));
                }
                if let Some(f) = filter {
                    stack.push((f, d + 1));
                }
            }
            Expr::Column { .. }
            | Expr::Number { .. }
            | Expr::Text(_)
            | Expr::Bool(_)
            | Expr::Null => {}
        }
    }
    max_depth
}

fn literal_tag(expr: &Expr) -> u8 {
    match expr {
        Expr::Number { .. } => 0,
        Expr::Text(_) => 1,
        Expr::Bool(_) => 2,
        _ => 255,
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    kind: ExpressionKind,
}

impl Parser {
    fn peek_kind(&self) -> &TokenKind {
        &self.tokens[self.pos].kind
    }

    fn peek_pos(&self) -> usize {
        self.tokens[self.pos].pos
    }

    fn bump(&mut self) -> TokenKind {
        let k = self.tokens[self.pos].kind.clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        k
    }

    fn next_depth(&self, depth: u32) -> Result<u32, ModelSpecError> {
        let next = depth + 1;
        if next > MAX_DEPTH {
            Err(syntax_limit("expression nesting depth exceeds 64 levels"))
        } else {
            Ok(next)
        }
    }

    fn is_kw(&self, kw: Kw) -> bool {
        matches!(self.peek_kind(), TokenKind::Kw(k) if *k == kw)
    }

    fn expect_kw(&mut self, kw: Kw, label: &str) -> Result<(), ModelSpecError> {
        if self.is_kw(kw) {
            self.bump();
            Ok(())
        } else {
            Err(syntax_at(self.peek_pos(), format!("expected `{label}`")))
        }
    }

    fn expect_rparen(&mut self) -> Result<(), ModelSpecError> {
        if matches!(self.peek_kind(), TokenKind::RParen) {
            self.bump();
            Ok(())
        } else {
            Err(syntax_at(self.peek_pos(), "expected `)`"))
        }
    }

    fn parse_or(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let mut left = self.parse_and(depth)?;
        while self.is_kw(Kw::Or) {
            self.bump();
            let right = self.parse_and(depth)?;
            left = Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let mut left = self.parse_not(depth)?;
        while self.is_kw(Kw::And) {
            self.bump();
            let right = self.parse_not(depth)?;
            left = Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_not(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        if self.is_kw(Kw::Not) {
            let nd = self.next_depth(depth)?;
            self.bump();
            let inner = self.parse_not(nd)?;
            Ok(Expr::Not(Box::new(inner)))
        } else {
            self.parse_predicate(depth)
        }
    }

    fn parse_predicate(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let left = self.parse_additive(depth)?;
        let pos = self.peek_pos();
        let expr = match self.peek_kind() {
            TokenKind::Eq
            | TokenKind::Ne
            | TokenKind::Lt
            | TokenKind::Lte
            | TokenKind::Gt
            | TokenKind::Gte => {
                let op = match self.bump() {
                    TokenKind::Eq => BinaryOp::Eq,
                    TokenKind::Ne => BinaryOp::Ne,
                    TokenKind::Lt => BinaryOp::Lt,
                    TokenKind::Lte => BinaryOp::Lte,
                    TokenKind::Gt => BinaryOp::Gt,
                    TokenKind::Gte => BinaryOp::Gte,
                    _ => unreachable!(),
                };
                let right = self.parse_additive(depth)?;
                Expr::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                }
            }
            TokenKind::Kw(Kw::In) => {
                self.bump();
                self.parse_in_tail(left, false)?
            }
            TokenKind::Kw(Kw::Not) if self.next_is_in() => {
                self.bump();
                self.bump();
                self.parse_in_tail(left, true)?
            }
            TokenKind::Kw(Kw::Is) => {
                self.bump();
                let negated = self.is_kw(Kw::Not);
                if negated {
                    self.bump();
                }
                self.expect_kw(Kw::Null, "NULL")?;
                Expr::IsNull {
                    expr: Box::new(left),
                    negated,
                }
            }
            _ => left,
        };

        if self.is_compare_or_membership_follow() {
            return Err(syntax_reason(
                pos.max(self.peek_pos()),
                "chained_comparison_needs_parentheses",
                "comparison operators cannot be chained without parentheses",
            ));
        }
        Ok(expr)
    }

    fn next_is_in(&self) -> bool {
        matches!(
            self.tokens.get(self.pos + 1).map(|t| &t.kind),
            Some(TokenKind::Kw(Kw::In))
        )
    }

    fn is_compare_or_membership_follow(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Eq
                | TokenKind::Ne
                | TokenKind::Lt
                | TokenKind::Lte
                | TokenKind::Gt
                | TokenKind::Gte
                | TokenKind::Kw(Kw::In)
                | TokenKind::Kw(Kw::Is)
        ) || (self.is_kw(Kw::Not) && self.next_is_in())
    }

    fn parse_in_tail(&mut self, left: Expr, negated: bool) -> Result<Expr, ModelSpecError> {
        let pos = self.peek_pos();
        if !matches!(self.peek_kind(), TokenKind::LParen) {
            return Err(syntax_at(pos, "expected `(` after IN"));
        }
        self.bump();
        if matches!(self.peek_kind(), TokenKind::RParen) {
            return Err(syntax_reason(
                pos,
                "empty_in_list",
                "IN list must not be empty",
            ));
        }
        let mut items = Vec::new();
        loop {
            let item_pos = self.peek_pos();
            let item = match self.bump() {
                TokenKind::Number(raw) => Expr::Number { raw },
                TokenKind::Text(s) => Expr::Text(s),
                TokenKind::Kw(Kw::True) => Expr::Bool(true),
                TokenKind::Kw(Kw::False) => Expr::Bool(false),
                TokenKind::Kw(Kw::Null) => {
                    return Err(syntax_reason(
                        item_pos,
                        "null_in_in_list",
                        "NULL is not allowed in IN list; use IS NULL",
                    ));
                }
                _ => {
                    return Err(syntax_reason(
                        item_pos,
                        "non_literal_in_in_list",
                        "IN list only accepts scalar literals",
                    ));
                }
            };
            items.push(item);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect_rparen()?;
        let first_tag = literal_tag(&items[0]);
        if items.iter().any(|i| literal_tag(i) != first_tag) {
            return Err(syntax_reason(
                pos,
                "mixed_in_literal_types",
                "IN list literals must share one base type",
            ));
        }
        Ok(Expr::InList {
            expr: Box::new(left),
            items,
            negated,
        })
    }

    fn parse_additive(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let mut left = self.parse_multiplicative(depth)?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_multiplicative(depth)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let mut left = self.parse_unary(depth)?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Mod,
                _ => break,
            };
            self.bump();
            let right = self.parse_unary(depth)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        if matches!(self.peek_kind(), TokenKind::Minus) {
            let nd = self.next_depth(depth)?;
            self.bump();
            let inner = self.parse_unary(nd)?;
            Ok(Expr::UnaryNeg(Box::new(inner)))
        } else if matches!(self.peek_kind(), TokenKind::Plus) {
            Err(syntax_reason(
                self.peek_pos(),
                "unary_plus_unsupported",
                "unary plus `+` is not supported",
            ))
        } else {
            self.parse_postfix(depth)
        }
    }

    fn parse_postfix(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let mut node = self.parse_primary(depth)?;
        if self.is_kw(Kw::Filter) {
            let pos = self.peek_pos();
            self.bump();
            if !matches!(self.peek_kind(), TokenKind::LParen) {
                return Err(syntax_at(self.peek_pos(), "expected `(` after FILTER"));
            }
            self.bump();
            self.expect_kw(Kw::Where, "WHERE")?;
            let nd = self.next_depth(depth)?;
            let cond = self.parse_expr(nd)?;
            self.expect_rparen()?;
            let Expr::Agg {
                func,
                arg,
                distinct,
                filter: _,
            } = node
            else {
                return Err(unsupported_at(
                    pos,
                    "filter_on_non_aggregate",
                    "FILTER is only allowed on aggregate calls",
                ));
            };
            if contains_aggregate(&cond) {
                return Err(syntax_reason(
                    pos,
                    "nested_aggregate_in_filter",
                    "aggregate calls are not allowed inside FILTER",
                ));
            }
            node = Expr::Agg {
                func,
                arg,
                distinct,
                filter: Some(Box::new(cond)),
            };
        }
        Ok(node)
    }

    fn parse_primary(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        let pos = self.peek_pos();
        match self.bump() {
            TokenKind::Number(raw) => Ok(Expr::Number { raw }),
            TokenKind::Text(s) => Ok(Expr::Text(s)),
            TokenKind::Kw(Kw::True) => Ok(Expr::Bool(true)),
            TokenKind::Kw(Kw::False) => Ok(Expr::Bool(false)),
            TokenKind::Kw(Kw::Null) => Ok(Expr::Null),
            TokenKind::LParen => {
                let nd = self.next_depth(depth)?;
                let inner = self.parse_expr(nd)?;
                self.expect_rparen()?;
                Ok(inner)
            }
            TokenKind::Kw(Kw::Case) => self.parse_case(pos, depth),
            TokenKind::Ident(name) => {
                if matches!(self.peek_kind(), TokenKind::LParen) {
                    self.parse_call(pos, &name, depth)
                } else if matches!(self.peek_kind(), TokenKind::Dot) {
                    self.bump();
                    let col = match self.bump() {
                        TokenKind::Ident(c) => c,
                        _ => {
                            return Err(syntax_at(
                                self.peek_pos(),
                                "expected physical column identifier after `source.`",
                            ));
                        }
                    };
                    if matches!(self.peek_kind(), TokenKind::Dot) {
                        return Err(unsupported_at(
                            pos,
                            "qualified_name_over_two_parts",
                            "identifiers with three or more parts are not supported",
                        ));
                    }
                    if name.eq_ignore_ascii_case("source") {
                        Ok(Expr::Column {
                            name: col,
                            namespace: ColumnNamespace::Physical,
                        })
                    } else {
                        Err(unsupported_at(
                            pos,
                            "qualified_name_prefix",
                            "only `source.` prefix is allowed for qualified column references",
                        ))
                    }
                } else {
                    let namespace = match self.kind {
                        ExpressionKind::FieldScalar => ColumnNamespace::Physical,
                        ExpressionKind::MetricAggregate => ColumnNamespace::Logical,
                    };
                    Ok(Expr::Column { name, namespace })
                }
            }
            other => Err(syntax_at(
                pos,
                format!("unexpected token {other:?} in expression"),
            )),
        }
    }

    fn parse_case(&mut self, case_pos: usize, depth: u32) -> Result<Expr, ModelSpecError> {
        match self.peek_kind() {
            TokenKind::Kw(Kw::When) => {}
            TokenKind::Ident(_) | TokenKind::Number(_) | TokenKind::Text(_) => {
                return Err(unsupported_at(
                    case_pos,
                    "simple_case_unsupported",
                    "simple CASE expr form is not supported; use CASE WHEN",
                ));
            }
            _ => return Err(syntax_at(self.peek_pos(), "expected `WHEN` after `CASE`")),
        }
        let nd = self.next_depth(depth)?;
        let mut arms = Vec::new();
        while self.is_kw(Kw::When) {
            self.bump();
            let cond = self.parse_expr(nd)?;
            self.expect_kw(Kw::Then, "THEN")?;
            let val = self.parse_expr(nd)?;
            arms.push((cond, val));
        }
        let else_expr = if self.is_kw(Kw::Else) {
            self.bump();
            Some(Box::new(self.parse_expr(nd)?))
        } else {
            None
        };
        self.expect_kw(Kw::End, "END")?;
        Ok(Expr::CaseWhen { arms, else_expr })
    }

    fn parse_call(
        &mut self,
        fn_pos: usize,
        name: &str,
        depth: u32,
    ) -> Result<Expr, ModelSpecError> {
        self.bump();
        let upper = name.to_ascii_uppercase();
        match upper.as_str() {
            "NULLIF" | "COALESCE" => {
                let nd = self.next_depth(depth)?;
                let a = self.parse_expr(nd)?;
                if !matches!(self.peek_kind(), TokenKind::Comma) {
                    return Err(syntax_reason(
                        self.peek_pos(),
                        "wrong_arg_count",
                        format!("{upper} requires exactly 2 arguments"),
                    ));
                }
                self.bump();
                let b = self.parse_expr(nd)?;
                self.expect_rparen()?;
                if upper == "NULLIF" {
                    Ok(Expr::NullIf(Box::new(a), Box::new(b)))
                } else {
                    Ok(Expr::Coalesce(Box::new(a), Box::new(b)))
                }
            }
            "SUM" | "COUNT" | "AVG" | "MIN" | "MAX" => {
                let func = match upper.as_str() {
                    "SUM" => AggFunc::Sum,
                    "COUNT" => AggFunc::Count,
                    "AVG" => AggFunc::Avg,
                    "MIN" => AggFunc::Min,
                    _ => AggFunc::Max,
                };
                let distinct = self.is_kw(Kw::Distinct);
                if distinct {
                    if func != AggFunc::Count {
                        return Err(unsupported_at(
                            fn_pos,
                            "distinct_only_supported_on_count",
                            "DISTINCT is only supported for COUNT",
                        ));
                    }
                    self.bump();
                }
                let arg = if matches!(self.peek_kind(), TokenKind::Star) {
                    if func != AggFunc::Count {
                        return Err(unsupported_at(
                            fn_pos,
                            "star_argument_not_count",
                            "`*` argument is only valid for COUNT",
                        ));
                    }
                    if distinct {
                        return Err(syntax_reason(
                            fn_pos,
                            "count_distinct_star_invalid",
                            "COUNT(DISTINCT *) is not valid",
                        ));
                    }
                    self.bump();
                    None
                } else if matches!(self.peek_kind(), TokenKind::RParen) {
                    return Err(syntax_reason(
                        fn_pos,
                        "wrong_arg_count",
                        format!("{upper} requires one argument or `*`"),
                    ));
                } else {
                    let nd = self.next_depth(depth)?;
                    Some(Box::new(self.parse_expr(nd)?))
                };
                self.expect_rparen()?;
                Ok(Expr::Agg {
                    func,
                    arg,
                    distinct,
                    filter: None,
                })
            }
            _ => Err(ModelSpecError::unsupported(
                format!("function `{name}` is not in the allowed whitelist"),
                "unsupported_function",
                json!({ "function": name, "position": fn_pos }),
            )),
        }
    }

    fn parse_expr(&mut self, depth: u32) -> Result<Expr, ModelSpecError> {
        self.parse_or(depth)
    }
}

/// 解析受限口径表达式为内部语法树并产出引用与聚合摘要（纯内存操作，不执行任何 SQL 或 IO）。
///
/// # Errors
///
/// - `EXPRESSION_SYNTAX_ERROR`：空表达式、括号/字符串未闭合、非字面量或空 `IN` 列表、链式比较、参数个数错误，或超出长度/token/深度预算（`details.reason == "limit_exceeded"`）。
/// - `UNSUPPORTED_EXPRESSION`：包含注释、分号、禁用 SQL 关键字、非白名单函数、非 COUNT 的 `DISTINCT`、非聚合 `FILTER`、简单 `CASE`、三段式限定名等白名单外语法。
/// - `INVALID_MODEL_CONFIG`：字段标量用途含聚合或指标聚合用途不含聚合（用途与聚合属性不符）。
pub fn parse_expression(
    input: &str,
    kind: ExpressionKind,
) -> Result<ParsedExpression, ModelSpecError> {
    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        kind,
    };
    let root = parser.parse_expr(0)?;
    if !matches!(parser.peek_kind(), TokenKind::Eof) {
        return Err(syntax_at(
            parser.peek_pos(),
            "unexpected trailing tokens after expression",
        ));
    }
    if ast_depth(&root) > MAX_DEPTH as usize {
        return Err(syntax_limit(
            "parsed expression tree depth exceeds 64 levels",
        ));
    }
    let summary = ExprSummary::from_expr(&root);
    match kind {
        ExpressionKind::FieldScalar if summary.has_aggregate => {
            return Err(ModelSpecError::invalid_config(
                "field scalar expression must not contain aggregate functions",
                Some("expression".to_string()),
                json!({ "reason": "aggregate_in_field_expression" }),
            ));
        }
        ExpressionKind::MetricAggregate if !summary.has_aggregate => {
            return Err(ModelSpecError::invalid_config(
                "metric expression must contain at least one aggregate function",
                Some("expression".to_string()),
                json!({ "reason": "metric_without_aggregate" }),
            ));
        }
        _ => {}
    }
    Ok(ParsedExpression { root, summary })
}

#[cfg(test)]
mod lexer_tests {
    use super::*;
    use serde_json::Value;

    fn ok(input: &str) {
        if let Err(e) = tokenize(input) {
            panic!("expected tokenize OK for `{input}`, got {e}");
        }
    }

    fn err_code(input: &str, expected: &str) {
        match tokenize(input) {
            Ok(_) => panic!("expected tokenize FAIL for `{input}`"),
            Err(e) => assert_eq!(
                e.code().as_str(),
                expected,
                "input `{input}` msg={}",
                e.message()
            ),
        }
    }

    #[test]
    fn strings_escapes_and_forbidden_isolation() {
        let toks = tokenize("'it''s'").unwrap();
        assert_eq!(toks[0].kind, TokenKind::Text("it's".to_string()));
        ok("'SELECT; -- DROP'");
        ok("SUM(a) FILTER (WHERE b = 'x''y')");
        err_code("'unclosed", "EXPRESSION_SYNTAX_ERROR");
    }

    #[test]
    fn number_formats() {
        ok("0 + 100 + 0.5");
        let dot_tokens = tokenize(".5").unwrap();
        assert!(matches!(dot_tokens[0].kind, TokenKind::Dot));
        assert!(matches!(dot_tokens[1].kind, TokenKind::Number(_)));
        err_code("5.", "EXPRESSION_SYNTAX_ERROR");
        err_code("1e5", "EXPRESSION_SYNTAX_ERROR");
    }

    #[test]
    fn forbidden_chars_and_keywords() {
        for bad in [
            ";",
            "\"a\"",
            "`a`",
            "--x",
            "/*x*/",
            "::int",
            "[1]",
            "{a:1}",
            "?",
            "$1",
            "@v",
            "#c",
            "SELECT a",
            "sElEcT a",
            "x BETWEEN 1 AND 2",
            "a OVER ()",
            "CAST(a AS INT)",
            "INSERT INTO t",
            "DROP TABLE t",
            "x */",
        ] {
            err_code(bad, "UNSUPPORTED_EXPRESSION");
        }
        ok("selectable + from_date");
    }

    #[test]
    fn symbol_matching_and_token_budget() {
        ok("a != b AND c <> d AND e <= f AND g >= h");
        let many = std::iter::repeat_n("a", 2050)
            .collect::<Vec<_>>()
            .join(" + ");
        match tokenize(&many) {
            Ok(_) => panic!("expected token budget error"),
            Err(e) => {
                assert_eq!(e.code().as_str(), "EXPRESSION_SYNTAX_ERROR");
                assert_eq!(
                    e.details()["reason"],
                    Value::String("limit_exceeded".to_string())
                );
            }
        }
    }
}
