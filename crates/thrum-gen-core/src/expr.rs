//! Small deterministic expression language used by species definitions.
//!
//! Expressions are evaluated entirely in [`Fx`] fixed-point arithmetic.
//!
//! ```text
//! expr    := term (('+' | '-') term)*
//! term    := unary (('*' | '/') unary)*
//! unary   := '-' unary | primary
//! primary := number | name | name '(' expr (',' expr)* ')' | '(' expr ')'
//! name    := [A-Za-z_][A-Za-z0-9_.]*
//! ```
//!
//! Functions: `min(a,b)`, `max(a,b)`, `clamp(x,lo,hi)`, `sat(x)` (clamp to 0..1),
//! `lerp(a,b,t)`, `smoothstep(e0,e1,x)`, `step(edge,x)` (1 when `x >= edge`),
//! `abs(x)`, `sqrt(x)`.
//!
//! Variable names are resolved by the caller. The conventional namespaces are
//! `trait.*` (genome), `adapt.*` (persistent adaptation), `temp.*` (temporary
//! state), `cond.*` (behavioural conditioning), `feature.*` (0 or 1),
//! `stage.*` (0 or 1), `injury.*` (severity per structure), `p.*` (phenotype
//! parameters) and the scalars `growth`, `age` and `elder`.

use crate::error::{OntogenError, Result};
use crate::fixed::Fx;

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(Fx),
    Var(String),
    Neg(Box<Expr>),
    Bin(Box<Expr>, char, Box<Expr>),
    Call(String, Vec<Expr>),
}

struct Parser<'a> {
    src: &'a str,
    chars: Vec<char>,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, msg: &str) -> OntogenError {
        OntogenError::new("expr.syntax", format!("{msg} at column {} in `{}`", self.pos + 1, self.src))
    }
    fn ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<char> {
        self.ws();
        self.chars.get(self.pos).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expr(&mut self) -> Result<Expr> {
        let mut lhs = self.term()?;
        loop {
            match self.peek() {
                Some(c @ ('+' | '-')) => {
                    self.pos += 1;
                    let rhs = self.term()?;
                    lhs = Expr::Bin(Box::new(lhs), c, Box::new(rhs));
                }
                _ => return Ok(lhs),
            }
        }
    }
    fn term(&mut self) -> Result<Expr> {
        let mut lhs = self.unary()?;
        loop {
            match self.peek() {
                Some(c @ ('*' | '/')) => {
                    self.pos += 1;
                    let rhs = self.unary()?;
                    lhs = Expr::Bin(Box::new(lhs), c, Box::new(rhs));
                }
                _ => return Ok(lhs),
            }
        }
    }
    fn unary(&mut self) -> Result<Expr> {
        if self.eat('-') {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        self.primary()
    }
    fn primary(&mut self) -> Result<Expr> {
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let e = self.expr()?;
                if !self.eat(')') {
                    return Err(self.err("expected `)`"));
                }
                Ok(e)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => {
                let start = self.pos;
                while self.pos < self.chars.len() && (self.chars[self.pos].is_ascii_digit() || self.chars[self.pos] == '.') {
                    self.pos += 1;
                }
                let text: String = self.chars[start..self.pos].iter().collect();
                let v: f64 = text.parse().map_err(|_| self.err("invalid number"))?;
                if v.abs() > 32767.0 {
                    return Err(self.err("number outside ±32767"));
                }
                Ok(Expr::Num(Fx::from_f64(v)))
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let start = self.pos;
                while self.pos < self.chars.len()
                    && (self.chars[self.pos].is_ascii_alphanumeric() || self.chars[self.pos] == '_' || self.chars[self.pos] == '.')
                {
                    self.pos += 1;
                }
                let name: String = self.chars[start..self.pos].iter().collect();
                if self.eat('(') {
                    let mut args = Vec::new();
                    if !self.eat(')') {
                        loop {
                            args.push(self.expr()?);
                            if self.eat(',') {
                                continue;
                            }
                            if self.eat(')') {
                                break;
                            }
                            return Err(self.err("expected `,` or `)`"));
                        }
                    }
                    let arity = match name.as_str() {
                        "abs" | "sqrt" | "sat" => 1,
                        "min" | "max" | "step" => 2,
                        "clamp" | "lerp" | "smoothstep" => 3,
                        _ => return Err(self.err(&format!("unknown function `{name}`"))),
                    };
                    if args.len() != arity {
                        return Err(self.err(&format!("`{name}` takes {arity} argument(s), got {}", args.len())));
                    }
                    Ok(Expr::Call(name, args))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Some(_) => Err(self.err("unexpected character")),
            None => Err(self.err("unexpected end of expression")),
        }
    }
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr> {
        let mut p = Parser { src, chars: src.chars().collect(), pos: 0 };
        let e = p.expr()?;
        if p.peek().is_some() {
            return Err(p.err("unexpected trailing input"));
        }
        Ok(e)
    }

    /// Evaluate with `lookup` resolving variable names. Unknown variables are an error.
    pub fn eval(&self, lookup: &dyn Fn(&str) -> Option<Fx>) -> Result<Fx> {
        Ok(match self {
            Expr::Num(v) => *v,
            Expr::Var(name) => {
                lookup(name).ok_or_else(|| OntogenError::new("expr.unknown_variable", format!("unknown variable `{name}`")).subject(name.clone()))?
            }
            Expr::Neg(e) => -e.eval(lookup)?,
            Expr::Bin(a, op, b) => {
                let (a, b) = (a.eval(lookup)?, b.eval(lookup)?);
                match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    _ => a / b,
                }
            }
            Expr::Call(name, args) => {
                let v: Vec<Fx> = args.iter().map(|a| a.eval(lookup)).collect::<Result<_>>()?;
                match name.as_str() {
                    "abs" => v[0].abs(),
                    "sqrt" => v[0].sqrt(),
                    "sat" => v[0].clamp01(),
                    "min" => v[0].min(v[1]),
                    "max" => v[0].max(v[1]),
                    "step" => {
                        if v[1] >= v[0] {
                            Fx::ONE
                        } else {
                            Fx::ZERO
                        }
                    }
                    "clamp" => v[0].clamp(v[1], v[2]),
                    "lerp" => Fx::lerp(v[0], v[1], v[2]),
                    _ => Fx::smoothstep(v[0], v[1], v[2]),
                }
            }
        })
    }

    /// Every variable name referenced, sorted and de-duplicated.
    pub fn variables(&self) -> Vec<String> {
        fn walk(e: &Expr, out: &mut Vec<String>) {
            match e {
                Expr::Num(_) => {}
                Expr::Var(n) => out.push(n.clone()),
                Expr::Neg(a) => walk(a, out),
                Expr::Bin(a, _, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Expr::Call(_, args) => args.iter().for_each(|a| walk(a, out)),
            }
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out.sort();
        out.dedup();
        out
    }
}

/// Parse and evaluate in one step.
pub fn eval_str(src: &str, lookup: &dyn Fn(&str) -> Option<Fx>) -> Result<Fx> {
    Expr::parse(src)?.eval(lookup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixed::fx;

    fn env(name: &str) -> Option<Fx> {
        match name {
            "trait.leg" => Some(fx(0.5)),
            "growth" => Some(fx(0.25)),
            _ => None,
        }
    }

    #[test]
    fn errors_are_structured() {
        assert_eq!(eval_str("1 +", &env).unwrap_err().code, "expr.syntax");
        assert_eq!(eval_str("nope(1)", &env).unwrap_err().code, "expr.syntax");
        assert_eq!(eval_str("min(1)", &env).unwrap_err().code, "expr.syntax");
        assert_eq!(eval_str("1 2", &env).unwrap_err().code, "expr.syntax");
        let e = eval_str("trait.missing * 2", &env).unwrap_err();
        assert_eq!(e.code, "expr.unknown_variable");
        assert_eq!(e.subjects, vec!["trait.missing"]);
    }
}
