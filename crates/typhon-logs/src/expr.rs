//! Expression series: `ATT.Roll-ATT.DesRoll`, `sqrt(MAG[0].MagX^2+MAG[0].MagY^2+MAG[0].MagZ^2)`.
//!
//! The parser compiles to a flat stack program, so evaluation neither recurses nor allocates per sample.

use crate::dataflash::DataflashLog;
use crate::error::{Error, Result};
use crate::series::{interpolate, interpolate_heading, sort_by_time, Sample};

const MAX_LENGTH: usize = 4096;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Signal {
    message: String,
    instance: Option<i64>,
    field: String,
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Const(f64),
    Load(usize),
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Call1(fn(f64) -> f64),
    Call2(fn(f64, f64) -> f64),
}

/// A compiled expression.
///
/// Operators `+ - * / % ^`, parentheses, constants `pi` and `e`, functions `abs sqrt exp log log10 sin cos tan asin
/// acos atan floor ceil round sign deg rad wrap180 wrap360` and, with two arguments, `atan2 min max pow hypot`.
/// Trigonometric functions take radians; `deg` and `rad` convert to degrees and to radians.
#[derive(Debug, Clone)]
pub struct Expression {
    ops: Vec<Op>,
    signals: Vec<Signal>,
}

fn function1(name: &str) -> Option<fn(f64) -> f64> {
    Some(match name {
        "abs" => f64::abs,
        "sqrt" => f64::sqrt,
        "exp" => f64::exp,
        "log" | "ln" => f64::ln,
        "log10" => f64::log10,
        "sin" => f64::sin,
        "cos" => f64::cos,
        "tan" => f64::tan,
        "asin" => f64::asin,
        "acos" => f64::acos,
        "atan" => f64::atan,
        "floor" => f64::floor,
        "ceil" => f64::ceil,
        "round" => f64::round,
        "sign" => |v| if v == 0.0 { 0.0 } else { v.signum() },
        "deg" | "degrees" => f64::to_degrees,
        "rad" | "radians" => f64::to_radians,
        "wrap180" | "wrap_180" => |v| (v + 180.0).rem_euclid(360.0) - 180.0,
        "wrap360" | "wrap_360" => |v| v.rem_euclid(360.0),
        _ => return None,
    })
}

fn function2(name: &str) -> Option<fn(f64, f64) -> f64> {
    Some(match name {
        "atan2" => f64::atan2,
        "min" => f64::min,
        "max" => f64::max,
        "pow" => f64::powf,
        "hypot" => f64::hypot,
        _ => return None,
    })
}

struct Parser<'a> {
    src: &'a [u8],
    at: usize,
    depth: usize,
    ops: Vec<Op>,
    signals: Vec<Signal>,
}

impl Parser<'_> {
    fn error<T>(&self, reason: impl Into<String>) -> Result<T> {
        Err(Error::Expression {
            column: self.at + 1,
            reason: reason.into(),
        })
    }

    fn peek(&mut self) -> Option<u8> {
        while self.src.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        self.src.get(self.at).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.at += hit as usize;
        hit
    }

    fn expect(&mut self, c: u8) -> Result<()> {
        if self.eat(c) {
            return Ok(());
        }
        self.error(format!("expected '{}'", c as char))
    }

    fn sum(&mut self) -> Result<()> {
        self.product()?;
        loop {
            let op = match self.peek() {
                Some(b'+') => Op::Add,
                Some(b'-') => Op::Sub,
                _ => return Ok(()),
            };
            self.at += 1;
            self.product()?;
            self.ops.push(op);
        }
    }

    fn product(&mut self) -> Result<()> {
        self.unary()?;
        loop {
            let op = match self.peek() {
                Some(b'*') => Op::Mul,
                Some(b'/') => Op::Div,
                Some(b'%') => Op::Rem,
                _ => return Ok(()),
            };
            self.at += 1;
            self.unary()?;
            self.ops.push(op);
        }
    }

    /// Every recursion passes through here, so this is where the depth is limited.
    fn unary(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("nested too deeply");
        }
        if self.eat(b'-') {
            self.unary()?;
            self.ops.push(Op::Neg);
        } else if self.eat(b'+') {
            self.unary()?;
        } else {
            self.primary()?;
            let python_power =
                self.peek() == Some(b'*') && self.src.get(self.at + 1) == Some(&b'*');
            if python_power {
                self.at += 1;
            }
            if python_power || self.peek() == Some(b'^') {
                self.at += 1;
                self.unary()?;
                self.ops.push(Op::Pow);
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn primary(&mut self) -> Result<()> {
        match self.peek() {
            Some(b'(') => {
                self.at += 1;
                self.sum()?;
                self.expect(b')')
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => self.number(),
            Some(c) if c.is_ascii_alphabetic() || c == b'_' => self.name(),
            Some(c) => self.error(format!("unexpected '{}'", c.escape_ascii())),
            None => self.error("unexpected end"),
        }
    }

    fn number(&mut self) -> Result<()> {
        let start = self.at;
        let digits = |p: &mut Self| {
            while p
                .src
                .get(p.at)
                .is_some_and(|c| c.is_ascii_digit() || *c == b'.')
            {
                p.at += 1;
            }
        };
        digits(self);
        if matches!(self.src.get(self.at), Some(b'e' | b'E')) {
            let sign = matches!(self.src.get(self.at + 1), Some(b'+' | b'-')) as usize;
            if self
                .src
                .get(self.at + 1 + sign)
                .is_some_and(u8::is_ascii_digit)
            {
                self.at += 1 + sign;
                digits(self);
            }
        }
        match std::str::from_utf8(&self.src[start..self.at])
            .ok()
            .and_then(|s| s.parse().ok())
        {
            Some(v) => self.ops.push(Op::Const(v)),
            None => return self.error("bad number"),
        }
        Ok(())
    }

    fn word(&mut self) -> String {
        let start = self.at;
        while self
            .src
            .get(self.at)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.src[start..self.at]).into_owned()
    }

    fn name(&mut self) -> Result<()> {
        let word = self.word();
        match self.peek() {
            Some(b'(') => {
                self.at += 1;
                self.sum()?;
                if let Some(f) = function1(&word) {
                    self.ops.push(Op::Call1(f));
                } else if let Some(f) = function2(&word) {
                    self.expect(b',')?;
                    self.sum()?;
                    self.ops.push(Op::Call2(f));
                } else {
                    return self.error(format!("unknown function {word}"));
                }
                self.expect(b')')
            }
            Some(b'[' | b'.') => {
                let instance = if self.eat(b'[') {
                    self.peek();
                    let digits = self.word();
                    let Ok(i) = digits.parse() else {
                        return self.error("bad instance number");
                    };
                    self.expect(b']')?;
                    Some(i)
                } else {
                    None
                };
                self.expect(b'.')?;
                let field = self.word();
                if field.is_empty() {
                    return self.error("field name missing");
                }
                let signal = Signal {
                    message: word,
                    instance,
                    field,
                };
                let i = self
                    .signals
                    .iter()
                    .position(|s| *s == signal)
                    .unwrap_or_else(|| {
                        self.signals.push(signal);
                        self.signals.len() - 1
                    });
                self.ops.push(Op::Load(i));
                Ok(())
            }
            _ => {
                self.ops.push(Op::Const(match word.as_str() {
                    "pi" => std::f64::consts::PI,
                    "e" => std::f64::consts::E,
                    _ => return self.error(format!("'{word}' needs a field, as in {word}.Field")),
                }));
                Ok(())
            }
        }
    }
}

impl Expression {
    pub fn parse(src: &str) -> Result<Expression> {
        let mut p = Parser {
            src: src.as_bytes(),
            at: 0,
            depth: 0,
            ops: Vec::new(),
            signals: Vec::new(),
        };
        if src.len() > MAX_LENGTH {
            return p.error("too long");
        }
        p.sum()?;
        if p.peek().is_some() {
            return p.error("unexpected text after the expression");
        }
        Ok(Expression {
            ops: p.ops,
            signals: p.signals,
        })
    }

    /// Signals used: message, instance, field.
    pub fn signals(&self) -> impl Iterator<Item = (&str, Option<i64>, &str)> {
        self.signals
            .iter()
            .map(|s| (s.message.as_str(), s.instance, s.field.as_str()))
    }

    fn run(&self, inputs: &[f64], stack: &mut Vec<f64>) -> Option<f64> {
        stack.clear();
        for op in &self.ops {
            let v = match *op {
                Op::Const(v) => v,
                Op::Load(i) => *inputs.get(i)?,
                Op::Neg => -stack.pop()?,
                Op::Call1(f) => f(stack.pop()?),
                _ => {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    match *op {
                        Op::Add => a + b,
                        Op::Sub => a - b,
                        Op::Mul => a * b,
                        Op::Div => a / b,
                        Op::Rem => a % b,
                        Op::Pow => a.powf(b),
                        Op::Call2(f) => f(a, b),
                        _ => return None,
                    }
                }
            };
            stack.push(v);
        }
        stack.pop().filter(|v| v.is_finite())
    }

    /// Evaluate against a log. The signal with most samples sets the time base and the others are interpolated to it,
    /// headings the short way round. Times not covered by every signal, and results that are not finite, are left out.
    pub fn eval(&self, log: &DataflashLog) -> Result<Vec<Sample>> {
        if self.signals.is_empty() {
            return Err(Error::Expression {
                column: 1,
                reason: "no log field used".into(),
            });
        }
        let mut data = Vec::with_capacity(self.signals.len());
        for s in &self.signals {
            let mut series = log.series(&s.message, s.instance, &s.field)?;
            sort_by_time(&mut series);
            data.push((series, log.unit(&s.message, &s.field) == Some("degheading")));
        }
        let mut base = 0;
        for (i, (series, _)) in data.iter().enumerate() {
            if series.len() > data[base].0.len() {
                base = i;
            }
        }
        let mut stack = Vec::new();
        let mut inputs = vec![0.0; data.len()];
        let mut out = Vec::with_capacity(data[base].0.len());
        'samples: for (n, &(t, _)) in data[base].0.iter().enumerate() {
            for (input, (series, heading)) in inputs.iter_mut().zip(&data) {
                *input = match series.get(n) {
                    // Fields of the same message line up sample by sample.
                    Some(s) if s.0 == t => s.1,
                    _ => match if *heading {
                        interpolate_heading(series, t)
                    } else {
                        interpolate(series, t)
                    } {
                        Some(v) => v,
                        None => continue 'samples,
                    },
                };
            }
            if let Some(v) = self.run(&inputs, &mut stack) {
                out.push((t, v));
            }
        }
        Ok(out)
    }
}

impl DataflashLog {
    /// Parse and evaluate an expression, see [`Expression`].
    pub fn eval(&self, expression: &str) -> Result<Vec<Sample>> {
        Expression::parse(expression)?.eval(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(src: &str) -> f64 {
        Expression::parse(src)
            .unwrap()
            .run(&[], &mut Vec::new())
            .unwrap()
    }

    #[test]
    fn arithmetic() {
        for (src, want) in [
            ("1+2*3", 7.0),
            ("-2^2", -4.0),
            ("2^3^2", 512.0),
            ("2**3", 8.0),
            ("2^-1", 0.5),
            ("(1+2)*3 - 4/2", 7.0),
            ("10-3-2", 5.0),
            ("7 % 4", 3.0),
            ("sqrt(3^2+4^2)", 5.0),
            ("max(1, min(5, 3))", 3.0),
            ("1.5e2 + 2e-1", 150.2),
            ("deg(pi)", 180.0),
            ("wrap180(350)", -10.0),
            ("--3", 3.0),
        ] {
            assert!((value(src) - want).abs() < 1e-12, "{src} = {}", value(src));
        }
    }

    #[test]
    fn rejects_nonsense() {
        for src in [
            "",
            "1+",
            "(1",
            "1)",
            "ATT",
            "ATT.",
            "ATT[x].Roll",
            "ATT[1]Roll",
            "foo(1)",
            "min(1)",
            "1 2",
            "1.2.3",
            "§",
            "ATT[-1].R",
        ] {
            assert!(Expression::parse(src).is_err(), "{src}");
        }
        assert!(Expression::parse(&"(".repeat(4000)).is_err());
        assert!(Expression::parse(&"-".repeat(4000)).is_err());
        assert!(Expression::parse(&"2^".repeat(2000)).is_err());
        assert!(Expression::parse(&"1+".repeat(5000)).is_err());
        assert!(Expression::parse(&format!("{}1", "1+".repeat(2000))).is_ok());
    }

    #[test]
    fn signals_are_shared() {
        let e = Expression::parse("sqrt(MAG[0].MagX^2 + MAG[0].MagX) + ATT.Roll").unwrap();
        let s: Vec<_> = e.signals().collect();
        assert_eq!(s, [("MAG", Some(0), "MagX"), ("ATT", None, "Roll")]);
    }
}
