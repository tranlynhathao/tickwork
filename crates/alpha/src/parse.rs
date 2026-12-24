//! Text to syntax tree, by precedence climbing.

use crate::plan::Error;

#[derive(Debug)]
pub enum Expr {
    Number(f64),
    Name(String),
    Call(String, Vec<Expr>),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
}

const SYMBOLS: [&str; 19] =
    ["||", "&&", "==", "!=", "<=", ">=", "<", ">", "+", "-", "*", "/", "^", "!", "?", ":", "(", ")", ","];

/// How tightly a binary operator binds.
fn binding(op: &str) -> Option<u8> {
    Some(match op {
        "||" => 1,
        "&&" => 2,
        "==" | "!=" => 3,
        "<" | ">" | "<=" | ">=" => 4,
        "+" | "-" => 5,
        "*" | "/" => 6,
        _ => return None,
    })
}

enum Token {
    Number(f64),
    Name(String),
    Symbol(&'static str),
}

fn tokens(text: &str) -> Result<Vec<Token>, Error> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let word = |f: fn(char) -> bool| rest.find(|c| !f(c)).unwrap_or(rest.len());
        let first = rest.as_bytes()[0];
        let used = if first.is_ascii_digit() || first == b'.' {
            let n = word(|c| c.is_ascii_digit() || c == '.');
            let value = rest[..n].parse().map_err(|_| Error(format!("bad number {:?}", &rest[..n])))?;
            out.push(Token::Number(value));
            n
        } else if first.is_ascii_alphabetic() || first == b'_' {
            let n = word(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
            out.push(Token::Name(rest[..n].to_ascii_lowercase()));
            n
        } else {
            let symbol = SYMBOLS.iter().find(|s| rest.starts_with(**s));
            let symbol = symbol.ok_or_else(|| Error(format!("unexpected {:?}", rest.chars().next())))?;
            out.push(Token::Symbol(symbol));
            symbol.len()
        };
        rest = rest[used..].trim_start();
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: u32,
}

impl Parser {
    fn peek_symbol(&self) -> Option<&'static str> {
        match self.tokens.get(self.at) {
            Some(Token::Symbol(s)) => Some(s),
            _ => None,
        }
    }

    fn eat(&mut self, symbol: &str) -> bool {
        let found = self.peek_symbol() == Some(symbol);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, symbol: &str) -> Result<(), Error> {
        if self.eat(symbol) { Ok(()) } else { Err(Error(format!("expected {symbol:?}"))) }
    }

    fn choice(&mut self) -> Result<Expr, Error> {
        self.depth += 1;
        if self.depth > 100 {
            return Err(Error("formula nests too deeply".into()));
        }
        let mut expr = self.binary(1)?;
        if self.eat("?") {
            let then = self.choice()?;
            self.expect(":")?;
            expr = Expr::Choice(Box::new(expr), Box::new(then), Box::new(self.choice()?));
        }
        self.depth -= 1;
        Ok(expr)
    }

    fn binary(&mut self, least: u8) -> Result<Expr, Error> {
        let mut left = self.unary()?;
        let mut chain = 0;
        while let Some(op) = self.peek_symbol()
            && let Some(bind) = binding(op)
            && bind >= least
        {
            self.at += 1;
            chain += 1;
            if chain > 1000 {
                return Err(Error("formula is too long".into()));
            }
            let right = self.binary(bind + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// A sign binds less tightly than `^`: `-x^2` is `-(x^2)`.
    fn unary(&mut self) -> Result<Expr, Error> {
        for op in ["-", "!"] {
            if self.eat(op) {
                self.depth += 1;
                if self.depth > 100 {
                    return Err(Error("formula nests too deeply".into()));
                }
                let inner = self.unary()?;
                self.depth -= 1;
                return Ok(Expr::Unary(op, Box::new(inner)));
            }
        }
        let base = self.atom()?;
        if self.eat("^") {
            return Ok(Expr::Binary("^", Box::new(base), Box::new(self.unary()?)));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Result<Expr, Error> {
        if self.eat("(") {
            let inner = self.choice()?;
            self.expect(")")?;
            return Ok(inner);
        }
        self.at += 1;
        match self.tokens.get(self.at - 1) {
            Some(&Token::Number(v)) => Ok(Expr::Number(v)),
            Some(Token::Name(name)) => {
                let name = name.clone();
                if !self.eat("(") {
                    return Ok(Expr::Name(name));
                }
                let mut args = vec![self.choice()?];
                while self.eat(",") {
                    args.push(self.choice()?);
                }
                self.expect(")")?;
                Ok(Expr::Call(name, args))
            }
            _ => Err(Error("a value is missing".into())),
        }
    }
}

pub fn parse(text: &str) -> Result<Expr, Error> {
    let mut parser = Parser { tokens: tokens(text)?, at: 0, depth: 0 };
    let expr = parser.choice()?;
    if parser.at < parser.tokens.len() {
        return Err(Error("text left over after the formula".into()));
    }
    Ok(expr)
}
