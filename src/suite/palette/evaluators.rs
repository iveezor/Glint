//! Feature #1 (Part B): Zero-Latency Built-In Command Palette Evaluators.
//!
//! Covers all inline Live Answer Card evaluators in pure Rust (`<0.1ms` offline):
//! - Full recursive-descent math parser (`+ - * / ^ % ()`, unary ops, implicit multiplication,
//!   `18% of 2450`, `2450 + 18%`, `15% off 200`, `sqrt`, `sin/cos/tan/ln/log/log2/exp/abs/pow`).
//! - Comprehensive unit converter (`px <-> rem`, `km <-> mi`, `c <-> f <-> k`, `kg <-> lb`,
//!   `gb <-> mib` / `gib`, length, mass, volume, speed, time, angle, storage).
//! - Hex / binary / decimal base converter & accurate sRGB / HSL / OKLCH color converter
//!   with live Nightfall swatch `0xAARRGGBB`.
//! - World timezone calculator (`time in tokyo`, `15:00 utc to est`, 65+ cities & zones).
//! - Offline + daily-cached ECB currency converter (`420 usd to eur`) with WinHTTP XML fetch.

use crate::shell;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fs, io,
    path::{Path, PathBuf},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{w, PCWSTR},
    Win32::Networking::WinHttp::*,
};

const MAX_PARSER_DEPTH: usize = 64;
const ECB_CACHE_FILENAME: &str = "ecb-rates-cache.json";
const ECB_DAILY_HOST: PCWSTR = w!("www.ecb.europa.eu");
const ECB_DAILY_PATH: PCWSTR = w!("/stats/eurofxref/eurofxref-daily.xml");
const MAX_ECB_XML_BYTES: usize = 128 * 1024;

/// Category of an evaluated Live Answer Card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalKind {
    Math,
    UnitConversion,
    ColorConversion,
    BaseConversion,
    Timezone,
    Currency,
    DevUtility,
    QrPreview,
    Dictionary,
    Translation,
}

impl EvalKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Math => "Calc",
            Self::UnitConversion => "Convert",
            Self::ColorConversion => "Color",
            Self::BaseConversion => "Base",
            Self::Timezone => "World Time",
            Self::Currency => "FX · ECB",
            Self::DevUtility => "Dev Util",
            Self::QrPreview => "QR",
            Self::Dictionary => "Define",
            Self::Translation => "Translate",
        }
    }
}

/// Instant Live Answer Card projected at the top of the Glint Command Palette.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvalAnswer {
    pub kind: EvalKind,
    pub expression: String,
    pub primary: String,
    pub secondary: String,
    pub copy_text: String,
    pub badge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swatch_argb: Option<u32>,
}

/// Top-level zero-latency evaluator entry point using current system time and currency table.
pub fn evaluate_query(query: &str, rates: &CurrencyTable) -> Option<EvalAnswer> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    evaluate_query_at(query, now_secs, rates)
}

/// Deterministic evaluator entry point taking explicit UTC epoch seconds (for reproducible tests).
pub fn evaluate_query_at(
    query: &str,
    now_utc_secs: i64,
    rates: &CurrencyTable,
) -> Option<EvalAnswer> {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }

    if let Some(ans) = eval_color(trimmed) {
        return Some(ans);
    }
    if let Some(ans) = eval_timezone(trimmed, now_utc_secs) {
        return Some(ans);
    }
    if let Some(ans) = eval_currency(trimmed, rates) {
        return Some(ans);
    }
    if let Some(ans) = eval_base_conversion(trimmed) {
        return Some(ans);
    }
    if let Some(ans) = eval_unit_conversion(trimmed) {
        return Some(ans);
    }
    if let Some(ans) = eval_math(trimmed) {
        return Some(ans);
    }
    None
}

// ============================================================================
// 1. Recursive-Descent Math Evaluator
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Percent,
    LParen,
    RParen,
    Comma,
}

/// Evaluates math expressions and natural percentage phrases (`18% of 2450`, `15% off 200`, etc.).
pub fn eval_math(input: &str) -> Option<EvalAnswer> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Natural percentage phrases first.
    if let Some((val, expr_desc)) = eval_percentage_phrase(trimmed) {
        if val.is_finite() {
            let formatted = format_number(val);
            return Some(EvalAnswer {
                kind: EvalKind::Math,
                expression: expr_desc,
                primary: formatted.clone(),
                secondary: "Enter · Copy result".into(),
                copy_text: formatted,
                badge: EvalKind::Math.badge().into(),
                swatch_argb: None,
            });
        }
    }

    let tokens = tokenize_math(trimmed)?;
    if tokens.is_empty() {
        return None;
    }
    // Avoid popping an answer card for a single bare number or bare identifier.
    if tokens.len() == 1 {
        if let Token::Ident(name) = &tokens[0] {
            if !matches!(name.as_str(), "pi" | "tau" | "phi") {
                return None;
            }
        } else {
            return None;
        }
    }
    // Require at least one operator, paren, percent, or known function/constant.
    let has_math_signal = tokens.iter().any(|t| {
        matches!(
            t,
            Token::Plus
                | Token::Minus
                | Token::Star
                | Token::Slash
                | Token::Caret
                | Token::Percent
                | Token::LParen
        ) || matches!(t, Token::Ident(s) if is_math_symbol(s))
    });
    if !has_math_signal {
        return None;
    }

    let mut parser = MathParser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    let value = parser.parse_expr()?;
    if parser.pos != tokens.len() || !value.is_finite() {
        return None;
    }

    let formatted = format_number(value);
    Some(EvalAnswer {
        kind: EvalKind::Math,
        expression: trimmed.to_owned(),
        primary: formatted.clone(),
        secondary: "Enter · Copy result".into(),
        copy_text: formatted,
        badge: EvalKind::Math.badge().into(),
        swatch_argb: None,
    })
}

fn eval_percentage_phrase(input: &str) -> Option<(f64, String)> {
    let lower = input.to_ascii_lowercase();

    // "<p>% of <base>"
    if let Some((left, right)) = lower.split_once("% of ") {
        let pct = eval_math_raw(left.trim())?;
        let base = eval_math_raw(right.trim())?;
        return Some((
            base * (pct / 100.0),
            format!("{}% of {}", format_number(pct), format_number(base)),
        ));
    }

    // "<p>% off <base>"
    if let Some((left, right)) = lower.split_once("% off ") {
        let pct = eval_math_raw(left.trim())?;
        let base = eval_math_raw(right.trim())?;
        return Some((
            base * (1.0 - pct / 100.0),
            format!("{}% off {}", format_number(pct), format_number(base)),
        ));
    }

    // "<base> + <p>%" or "<base> - <p>%"
    if lower.ends_with('%') {
        let without_pct = lower[..lower.len() - 1].trim();
        if let Some((base_s, pct_s)) = without_pct.rsplit_once('+') {
            if let (Some(base), Some(pct)) =
                (eval_math_raw(base_s.trim()), eval_math_raw(pct_s.trim()))
            {
                return Some((
                    base * (1.0 + pct / 100.0),
                    format!("{} + {}%", format_number(base), format_number(pct)),
                ));
            }
        }
        if let Some((base_s, pct_s)) = without_pct.rsplit_once('-') {
            if !base_s.trim().is_empty() {
                if let (Some(base), Some(pct)) =
                    (eval_math_raw(base_s.trim()), eval_math_raw(pct_s.trim()))
                {
                    return Some((
                        base * (1.0 - pct / 100.0),
                        format!("{} - {}%", format_number(base), format_number(pct)),
                    ));
                }
            }
        }
    }

    // "<a> is what % of <b>"
    if let Some((left, right)) = lower.split_once(" is what % of ") {
        let a = eval_math_raw(left.trim())?;
        let b = eval_math_raw(right.trim())?;
        if b.abs() > 1e-15 {
            return Some((
                (a / b) * 100.0,
                format!("{} / {} as %", format_number(a), format_number(b)),
            ));
        }
    }

    None
}

/// Evaluates a raw math sub-expression to `f64` (allows bare numbers).
pub fn eval_math_raw(input: &str) -> Option<f64> {
    let tokens = tokenize_math(input.trim())?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = MathParser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    let val = parser.parse_expr()?;
    (parser.pos == tokens.len() && val.is_finite()).then_some(val)
}

fn is_math_symbol(s: &str) -> bool {
    matches!(
        s,
        "pi" | "e"
            | "tau"
            | "phi"
            | "sqrt"
            | "cbrt"
            | "abs"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "ln"
            | "log"
            | "log10"
            | "log2"
            | "exp"
            | "floor"
            | "ceil"
            | "round"
            | "min"
            | "max"
            | "pow"
            | "deg"
            | "rad"
    )
}

fn tokenize_math(input: &str) -> Option<Vec<Token>> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Unicode π / × / ÷ support.
        if !b.is_ascii() {
            let rest = &input[i..];
            if let Some(ch) = rest.chars().next() {
                let len = ch.len_utf8();
                match ch {
                    'π' => out.push(Token::Ident("pi".into())),
                    '×' | '·' => out.push(Token::Star),
                    '÷' => out.push(Token::Slash),
                    '−' => out.push(Token::Minus),
                    _ => return None,
                }
                i += len;
                continue;
            }
            return None;
        }

        match b {
            b'+' => {
                out.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                out.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    out.push(Token::Caret);
                    i += 2;
                } else {
                    out.push(Token::Star);
                    i += 1;
                }
            }
            b'/' => {
                out.push(Token::Slash);
                i += 1;
            }
            b'^' => {
                out.push(Token::Caret);
                i += 1;
            }
            b'%' => {
                out.push(Token::Percent);
                i += 1;
            }
            b'(' => {
                out.push(Token::LParen);
                i += 1;
            }
            b')' => {
                out.push(Token::RParen);
                i += 1;
            }
            b',' => {
                out.push(Token::Comma);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                // Hex / binary / octal prefix check.
                if b == b'0' && i + 2 < bytes.len() {
                    let prefix = bytes[i + 1].to_ascii_lowercase();
                    if matches!(prefix, b'x' | b'b' | b'o') {
                        i += 2;
                        let digits_start = i;
                        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_')
                        {
                            i += 1;
                        }
                        let raw: String = input[digits_start..i]
                            .chars()
                            .filter(|&c| c != '_')
                            .collect();
                        let radix = match prefix {
                            b'x' => 16,
                            b'b' => 2,
                            _ => 8,
                        };
                        let parsed = u64::from_str_radix(&raw, radix).ok()?;
                        out.push(Token::Number(parsed as f64));
                        continue;
                    }
                }
                let mut seen_dot = b == b'.';
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_digit() || c == b'_' {
                        i += 1;
                    } else if c == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                // Scientific notation `1.5e-3`.
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    let exp_mark = i;
                    let mut j = i + 1;
                    if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
                        j += 1;
                    }
                    let exp_digits = j;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > exp_digits {
                        i = j;
                    } else {
                        i = exp_mark;
                    }
                }
                let clean: String = input[start..i].chars().filter(|&c| c != '_').collect();
                let val = clean.parse::<f64>().ok()?;
                out.push(Token::Number(val));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = input[start..i].to_ascii_lowercase();
                if ident == "mod" {
                    out.push(Token::Percent);
                } else {
                    out.push(Token::Ident(ident));
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

struct MathParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

impl<'a> MathParser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_expr(&mut self) -> Option<f64> {
        if self.depth >= MAX_PARSER_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = self.parse_add_sub();
        self.depth -= 1;
        res
    }

    fn parse_add_sub(&mut self) -> Option<f64> {
        let mut left = self.parse_mul_div()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.next();
                    left += self.parse_mul_div()?;
                }
                Token::Minus => {
                    self.next();
                    left -= self.parse_mul_div()?;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_mul_div(&mut self) -> Option<f64> {
        let mut left = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Token::Star) => {
                    self.next();
                    left *= self.parse_unary()?;
                }
                Some(Token::Slash) => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    left /= rhs;
                }
                Some(Token::Percent) => {
                    self.next();
                    // Treat `%` as modulo if followed by an operand, otherwise postfix percent `/100`.
                    if self.starts_value() {
                        let rhs = self.parse_unary()?;
                        if rhs == 0.0 {
                            return None;
                        }
                        left %= rhs;
                    } else {
                        left /= 100.0;
                    }
                }
                // Implicit multiplication: `2(3+4)`, `2pi`, `(1+2)(3+4)`.
                Some(Token::LParen | Token::Ident(_)) => {
                    left *= self.parse_unary()?;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn starts_value(&self) -> bool {
        matches!(
            self.peek(),
            Some(Token::Number(_) | Token::Ident(_) | Token::LParen | Token::Plus | Token::Minus)
        )
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Some(-self.parse_unary()?)
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_primary()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.next();
            let exp = self.parse_unary()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.next()? {
            Token::Number(v) => Some(*v),
            Token::LParen => {
                let inner = self.parse_expr()?;
                match self.next() {
                    Some(Token::RParen) => Some(inner),
                    _ => None,
                }
            }
            Token::Ident(name) => match name.as_str() {
                "pi" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                "tau" => Some(std::f64::consts::TAU),
                "phi" => Some(std::f64::consts::GOLDEN_RATIO),
                func => self.parse_function_call(func),
            },
            _ => None,
        }
    }

    fn parse_function_call(&mut self, func: &str) -> Option<f64> {
        if !matches!(self.next(), Some(Token::LParen)) {
            return None;
        }
        let mut args = Vec::with_capacity(2);
        if !matches!(self.peek(), Some(Token::RParen)) {
            loop {
                args.push(self.parse_expr()?);
                match self.peek() {
                    Some(Token::Comma) => {
                        self.next();
                    }
                    Some(Token::RParen) => break,
                    _ => return None,
                }
            }
        }
        if !matches!(self.next(), Some(Token::RParen)) {
            return None;
        }

        match (func, args.as_slice()) {
            ("sqrt", [x]) if *x >= 0.0 => Some(x.sqrt()),
            ("cbrt", [x]) => Some(x.cbrt()),
            ("abs", [x]) => Some(x.abs()),
            ("sin", [x]) => Some(x.sin()),
            ("cos", [x]) => Some(x.cos()),
            ("tan", [x]) => Some(x.tan()),
            ("asin", [x]) if (-1.0..=1.0).contains(x) => Some(x.asin()),
            ("acos", [x]) if (-1.0..=1.0).contains(x) => Some(x.acos()),
            ("atan", [x]) => Some(x.atan()),
            ("ln", [x]) if *x > 0.0 => Some(x.ln()),
            ("log" | "log10", [x]) if *x > 0.0 => Some(x.log10()),
            ("log2", [x]) if *x > 0.0 => Some(x.log2()),
            ("exp", [x]) => Some(x.exp()),
            ("floor", [x]) => Some(x.floor()),
            ("ceil", [x]) => Some(x.ceil()),
            ("round", [x]) => Some(x.round()),
            ("deg", [x]) => Some(x.to_degrees()),
            ("rad", [x]) => Some(x.to_radians()),
            ("pow", [a, b]) => Some(a.powf(*b)),
            ("min", [a, b]) => Some(a.min(*b)),
            ("max", [a, b]) => Some(a.max(*b)),
            _ => None,
        }
    }
}

// ============================================================================
// 2. Unit Converter (`px <-> rem`, `km <-> mi`, `c <-> f`, `kg <-> lb`, `gb <-> mib`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitDimension {
    Css,
    Length,
    Temperature,
    Mass,
    Data,
    Speed,
    Time,
    Angle,
    Volume,
}

#[derive(Clone, Copy, Debug)]
struct UnitSpec {
    dim: UnitDimension,
    canonical: &'static str,
    /// Conversion factor to the dimension's base unit (ignored for Temperature).
    to_base: f64,
}

fn lookup_unit(raw: &str) -> Option<UnitSpec> {
    let key = raw.trim().trim_start_matches('°').to_ascii_lowercase();
    use UnitDimension::*;
    let spec = match key.as_str() {
        // CSS (base = px, default root = 16px)
        "px" | "pixel" | "pixels" => UnitSpec {
            dim: Css,
            canonical: "px",
            to_base: 1.0,
        },
        "rem" | "em" => UnitSpec {
            dim: Css,
            canonical: "rem",
            to_base: 16.0,
        },
        "pt" | "point" | "points" => UnitSpec {
            dim: Css,
            canonical: "pt",
            to_base: 96.0 / 72.0,
        },

        // Length (base = meter)
        "mm" | "millimeter" | "millimeters" => UnitSpec {
            dim: Length,
            canonical: "mm",
            to_base: 0.001,
        },
        "cm" | "centimeter" | "centimeters" => UnitSpec {
            dim: Length,
            canonical: "cm",
            to_base: 0.01,
        },
        "m" | "meter" | "meters" | "metre" | "metres" => UnitSpec {
            dim: Length,
            canonical: "m",
            to_base: 1.0,
        },
        "km" | "kilometer" | "kilometers" | "kilometre" => UnitSpec {
            dim: Length,
            canonical: "km",
            to_base: 1_000.0,
        },
        "in" | "inch" | "inches" => UnitSpec {
            dim: Length,
            canonical: "in",
            to_base: 0.0254,
        },
        "ft" | "foot" | "feet" => UnitSpec {
            dim: Length,
            canonical: "ft",
            to_base: 0.3048,
        },
        "yd" | "yard" | "yards" => UnitSpec {
            dim: Length,
            canonical: "yd",
            to_base: 0.9144,
        },
        "mi" | "mile" | "miles" => UnitSpec {
            dim: Length,
            canonical: "mi",
            to_base: 1_609.344,
        },
        "nmi" => UnitSpec {
            dim: Length,
            canonical: "nmi",
            to_base: 1_852.0,
        },

        // Temperature (handled specially)
        "c" | "celsius" | "centigrade" => UnitSpec {
            dim: Temperature,
            canonical: "°C",
            to_base: 1.0,
        },
        "f" | "fahrenheit" => UnitSpec {
            dim: Temperature,
            canonical: "°F",
            to_base: 2.0,
        },
        "k" | "kelvin" => UnitSpec {
            dim: Temperature,
            canonical: "K",
            to_base: 3.0,
        },

        // Mass (base = kilogram)
        "mg" | "milligram" | "milligrams" => UnitSpec {
            dim: Mass,
            canonical: "mg",
            to_base: 1e-6,
        },
        "g" | "gram" | "grams" => UnitSpec {
            dim: Mass,
            canonical: "g",
            to_base: 0.001,
        },
        "kg" | "kilogram" | "kilograms" => UnitSpec {
            dim: Mass,
            canonical: "kg",
            to_base: 1.0,
        },
        "t" | "tonne" | "tonnes" => UnitSpec {
            dim: Mass,
            canonical: "t",
            to_base: 1_000.0,
        },
        "oz" | "ounce" | "ounces" => UnitSpec {
            dim: Mass,
            canonical: "oz",
            to_base: 0.028_349_523_125,
        },
        "lb" | "lbs" | "pound" | "pounds" => UnitSpec {
            dim: Mass,
            canonical: "lb",
            to_base: 0.453_592_37,
        },
        "st" | "stone" => UnitSpec {
            dim: Mass,
            canonical: "st",
            to_base: 6.350_293_18,
        },

        // Data storage (base = bytes; SI decimal vs IEC binary!)
        "b" | "byte" | "bytes" => UnitSpec {
            dim: Data,
            canonical: "B",
            to_base: 1.0,
        },
        "kb" => UnitSpec {
            dim: Data,
            canonical: "KB",
            to_base: 1_000.0,
        },
        "mb" => UnitSpec {
            dim: Data,
            canonical: "MB",
            to_base: 1_000_000.0,
        },
        "gb" => UnitSpec {
            dim: Data,
            canonical: "GB",
            to_base: 1_000_000_000.0,
        },
        "tb" => UnitSpec {
            dim: Data,
            canonical: "TB",
            to_base: 1_000_000_000_000.0,
        },
        "kib" => UnitSpec {
            dim: Data,
            canonical: "KiB",
            to_base: 1_024.0,
        },
        "mib" => UnitSpec {
            dim: Data,
            canonical: "MiB",
            to_base: 1_048_576.0,
        },
        "gib" => UnitSpec {
            dim: Data,
            canonical: "GiB",
            to_base: 1_073_741_824.0,
        },
        "tib" => UnitSpec {
            dim: Data,
            canonical: "TiB",
            to_base: 1_099_511_627_776.0,
        },

        // Speed (base = m/s)
        "mps" | "m/s" => UnitSpec {
            dim: Speed,
            canonical: "m/s",
            to_base: 1.0,
        },
        "kmh" | "kph" | "km/h" => UnitSpec {
            dim: Speed,
            canonical: "km/h",
            to_base: 1.0 / 3.6,
        },
        "mph" => UnitSpec {
            dim: Speed,
            canonical: "mph",
            to_base: 0.447_04,
        },
        "kn" | "kt" | "knots" => UnitSpec {
            dim: Speed,
            canonical: "kn",
            to_base: 1_852.0 / 3_600.0,
        },

        // Time (base = seconds)
        "ms" | "millis" => UnitSpec {
            dim: Time,
            canonical: "ms",
            to_base: 0.001,
        },
        "s" | "sec" | "secs" | "second" | "seconds" => UnitSpec {
            dim: Time,
            canonical: "s",
            to_base: 1.0,
        },
        "min" | "mins" | "minute" | "minutes" => UnitSpec {
            dim: Time,
            canonical: "min",
            to_base: 60.0,
        },
        "h" | "hr" | "hrs" | "hour" | "hours" => UnitSpec {
            dim: Time,
            canonical: "hr",
            to_base: 3_600.0,
        },
        "d" | "day" | "days" => UnitSpec {
            dim: Time,
            canonical: "day",
            to_base: 86_400.0,
        },
        "wk" | "week" | "weeks" => UnitSpec {
            dim: Time,
            canonical: "wk",
            to_base: 604_800.0,
        },

        // Angle (base = radians)
        "deg" | "degree" | "degrees" => UnitSpec {
            dim: Angle,
            canonical: "°",
            to_base: std::f64::consts::PI / 180.0,
        },
        "rad" | "radian" | "radians" => UnitSpec {
            dim: Angle,
            canonical: "rad",
            to_base: 1.0,
        },

        // Volume (base = liter)
        "ml" | "milliliter" | "milliliters" => UnitSpec {
            dim: Volume,
            canonical: "mL",
            to_base: 0.001,
        },
        "l" | "liter" | "liters" | "litre" | "litres" => UnitSpec {
            dim: Volume,
            canonical: "L",
            to_base: 1.0,
        },
        "gal" | "gallon" | "gallons" => UnitSpec {
            dim: Volume,
            canonical: "gal",
            to_base: 3.785_411_784,
        },
        "cup" | "cups" => UnitSpec {
            dim: Volume,
            canonical: "cup",
            to_base: 0.236_588_236_5,
        },
        "floz" => UnitSpec {
            dim: Volume,
            canonical: "fl oz",
            to_base: 0.029_573_529_562_5,
        },
        _ => return None,
    };
    Some(spec)
}

/// Evaluates unit conversions like `320px to rem`, `100 c to f`, `50 kg to lb`, `1 gb to mib`.
pub fn eval_unit_conversion(input: &str) -> Option<EvalAnswer> {
    let (left, right) = split_conversion_phrase(input)?;
    let (val, from_unit_str) = split_number_and_unit(left)?;
    let from = lookup_unit(from_unit_str)?;
    let to = lookup_unit(right.trim())?;
    if from.dim != to.dim {
        return None;
    }

    let result = if from.dim == UnitDimension::Temperature {
        let celsius = match from.canonical {
            "°C" => val,
            "°F" => (val - 32.0) * 5.0 / 9.0,
            "K" => val - 273.15,
            _ => return None,
        };
        match to.canonical {
            "°C" => celsius,
            "°F" => celsius * 9.0 / 5.0 + 32.0,
            "K" => celsius + 273.15,
            _ => return None,
        }
    } else {
        val * from.to_base / to.to_base
    };
    if !result.is_finite() {
        return None;
    }

    let num_str = format_number(result);
    let primary = format!("{num_str} {}", to.canonical);
    let expr = format!(
        "{} {} → {}",
        format_number(val),
        from.canonical,
        to.canonical
    );
    Some(EvalAnswer {
        kind: EvalKind::UnitConversion,
        expression: expr,
        primary: primary.clone(),
        secondary: if from.dim == UnitDimension::Css {
            "Root font size: 16px · Enter · Copy".into()
        } else {
            "Enter · Copy conversion".into()
        },
        copy_text: primary,
        badge: EvalKind::UnitConversion.badge().into(),
        swatch_argb: None,
    })
}

fn split_conversion_phrase(input: &str) -> Option<(&str, &str)> {
    let lower = input.to_ascii_lowercase();
    for sep in [" to ", " in ", " -> ", " => "] {
        if let Some(idx) = lower.find(sep) {
            let left = input[..idx].trim();
            let right = input[idx + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left, right));
            }
        }
    }
    None
}

fn split_number_and_unit(raw: &str) -> Option<(f64, &str)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Find end of leading numeric literal (allowing optional leading `-`/`+` and decimal).
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if matches!(bytes[0], b'-' | b'+') {
        i += 1;
    }
    let digits_start = i;
    let mut seen_dot = false;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_digit() || c == b'_' || c == b',' {
            i += 1;
        } else if c == b'.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if i == digits_start {
        return None;
    }
    let num_clean: String = s[..i].chars().filter(|&c| c != '_' && c != ',').collect();
    let val = num_clean.parse::<f64>().ok()?;
    let unit = s[i..].trim();
    if unit.is_empty() {
        None
    } else {
        Some((val, unit))
    }
}

// ============================================================================
// 3. Base (Hex / Bin / Oct / Dec) & Color (Hex / RGB / HSL / OKLCH) Converters
// ============================================================================

/// Evaluates base conversions (`0xff to bin`, `255 to hex`, `0b101010`, `0x7cc6ff`).
pub fn eval_base_conversion(input: &str) -> Option<EvalAnswer> {
    let trimmed = input.trim();
    if let Some((left, right)) = split_conversion_phrase(trimmed) {
        let val = parse_int_literal(left)?;
        let target = right.trim().to_ascii_lowercase();
        let (primary, secondary) = match target.as_str() {
            "hex" | "hexadecimal" | "16" => {
                (format!("0x{val:X}"), format!("Dec {val} · Bin 0b{val:b}"))
            }
            "bin" | "binary" | "2" => (format!("0b{val:b}"), format!("Dec {val} · Hex 0x{val:X}")),
            "oct" | "octal" | "8" => (format!("0o{val:o}"), format!("Dec {val} · Hex 0x{val:X}")),
            "dec" | "decimal" | "10" => (val.to_string(), format!("Hex 0x{val:X} · Bin 0b{val:b}")),
            _ => return None,
        };
        return Some(EvalAnswer {
            kind: EvalKind::BaseConversion,
            expression: trimmed.to_owned(),
            primary: primary.clone(),
            secondary,
            copy_text: primary,
            badge: EvalKind::BaseConversion.badge().into(),
            swatch_argb: None,
        });
    }

    // Bare `0x...` or `0b...` literal auto-converts to decimal & companion base.
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with("0x") || lower.starts_with("0b") || lower.starts_with("0o"))
        && !lower.contains(' ')
    {
        let val = parse_int_literal(trimmed)?;
        let primary = val.to_string();
        let secondary = format!("Hex 0x{val:X} · Bin 0b{val:b} · Oct 0o{val:o}");
        return Some(EvalAnswer {
            kind: EvalKind::BaseConversion,
            expression: trimmed.to_owned(),
            primary: primary.clone(),
            secondary,
            copy_text: primary,
            badge: EvalKind::BaseConversion.badge().into(),
            swatch_argb: None,
        });
    }
    None
}

fn parse_int_literal(raw: &str) -> Option<u64> {
    let s = raw.trim().replace('_', "");
    let lower = s.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = lower.strip_prefix("0b") {
        u64::from_str_radix(bin, 2).ok()
    } else if let Some(oct) = lower.strip_prefix("0o") {
        u64::from_str_radix(oct, 8).ok()
    } else {
        lower.parse::<u64>().ok()
    }
}

/// Complete sRGB / HSL / OKLCH representation for color conversion and preview swatches.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorFormats {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub argb: u32,
    pub hex: String,
    pub rgb: String,
    pub hsl: String,
    pub oklch: String,
}

impl ColorFormats {
    pub fn from_rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        let argb = (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let hex = if a == 255 {
            format!("#{r:02X}{g:02X}{b:02X}")
        } else {
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        };
        let rgb = if a == 255 {
            format!("rgb({r}, {g}, {b})")
        } else {
            format!("rgba({r}, {g}, {b}, {:.2})", f64::from(a) / 255.0)
        };
        let (h, s, l) = rgb_to_hsl(r, g, b);
        let hsl = format!("hsl({h:.0}, {:.0}%, {:.0}%)", s * 100.0, l * 100.0);
        let (ol, oc, oh) = rgb_to_oklch(r, g, b);
        let oklch = format!("oklch({ol:.3} {oc:.3} {oh:.1})");
        Self {
            r,
            g,
            b,
            a,
            argb,
            hex,
            rgb,
            hsl,
            oklch,
        }
    }
}

/// Evaluates `#7CC6FF`, `rgb(...)`, `hsl(...)`, `oklch(...)` and explicit `<color> to <fmt>`.
pub fn eval_color(input: &str) -> Option<EvalAnswer> {
    let trimmed = input.trim();
    let (color_expr, target_fmt) = if let Some((l, r)) = split_conversion_phrase(trimmed) {
        let fmt = r.trim().to_ascii_lowercase();
        if matches!(fmt.as_str(), "hex" | "rgb" | "hsl" | "oklch") {
            (l, Some(fmt))
        } else {
            (trimmed, None)
        }
    } else {
        (trimmed, None)
    };

    let (r, g, b, a) = parse_color_rgba(color_expr)?;
    let formats = ColorFormats::from_rgba(r, g, b, a);
    let primary = match target_fmt.as_deref() {
        Some("hex") => formats.hex.clone(),
        Some("rgb") => formats.rgb.clone(),
        Some("hsl") => formats.hsl.clone(),
        Some("oklch") => formats.oklch.clone(),
        _ => {
            if color_expr.starts_with('#') {
                formats.rgb.clone()
            } else {
                formats.hex.clone()
            }
        }
    };
    let secondary = format!("{} · {} · {}", formats.hex, formats.hsl, formats.oklch);
    Some(EvalAnswer {
        kind: EvalKind::ColorConversion,
        expression: trimmed.to_owned(),
        primary: primary.clone(),
        secondary,
        copy_text: primary,
        badge: EvalKind::ColorConversion.badge().into(),
        swatch_argb: Some(formats.argb),
    })
}

pub fn parse_color_rgba(raw: &str) -> Option<(u8, u8, u8, u8)> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some((r, g, b, 255))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some((r, g, b, 255))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some((r, g, b, a))
            }
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() == 3 || parts.len() == 4 {
            let r = parts[0].parse::<f64>().ok()?.clamp(0.0, 255.0).round() as u8;
            let g = parts[1].parse::<f64>().ok()?.clamp(0.0, 255.0).round() as u8;
            let b = parts[2].parse::<f64>().ok()?.clamp(0.0, 255.0).round() as u8;
            let a = if parts.len() == 4 {
                let av = parts[3].trim_end_matches('%').parse::<f64>().ok()?;
                let norm = if parts[3].ends_with('%') {
                    av / 100.0
                } else if av > 1.0 {
                    av / 255.0
                } else {
                    av
                };
                (norm.clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                255
            };
            return Some((r, g, b, a));
        }
    }

    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() == 3 || parts.len() == 4 {
            let h = parts[0].trim_end_matches("deg").parse::<f64>().ok()?;
            let sat = parts[1].trim_end_matches('%').parse::<f64>().ok()? / 100.0;
            let light = parts[2].trim_end_matches('%').parse::<f64>().ok()? / 100.0;
            let (r, g, b) = hsl_to_rgb(h, sat.clamp(0.0, 1.0), light.clamp(0.0, 1.0));
            return Some((r, g, b, 255));
        }
    }

    if let Some(inner) = lower
        .strip_prefix("oklch(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() == 3 || parts.len() == 4 {
            let l_raw = parts[0].trim_end_matches('%').parse::<f64>().ok()?;
            let l = if parts[0].ends_with('%') {
                l_raw / 100.0
            } else {
                l_raw
            };
            let c = parts[1].parse::<f64>().ok()?;
            let h = parts[2].trim_end_matches("deg").parse::<f64>().ok()?;
            let (r, g, b) = oklch_to_rgb(l.clamp(0.0, 1.0), c.max(0.0), h);
            return Some((r, g, b, 255));
        }
    }

    None
}

pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-12 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-12 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-12 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h.rem_euclid(360.0), s, l)
}

pub fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0) / 360.0;
    if s <= 1e-12 {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let r = (hue_to_rgb(h + 1.0 / 3.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    let g = (hue_to_rgb(h) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (hue_to_rgb(h - 1.0 / 3.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    (r, g, b)
}

fn srgb_to_linear(u: u8) -> f64 {
    let c = f64::from(u) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Exact Björn Ottosson sRGB -> OKLCH conversion `(L in 0..1, C >= 0, H in 0..360)`.
pub fn rgb_to_oklch(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);

    let l = 0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb;
    let m = 0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb;
    let s = 0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    let ok_l = 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_;
    let ok_a = 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_;
    let ok_b = 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_;

    let c = (ok_a * ok_a + ok_b * ok_b).sqrt();
    let h = if c < 1e-7 {
        0.0
    } else {
        ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0)
    };
    (ok_l.clamp(0.0, 1.0), c, h)
}

/// Exact Björn Ottosson OKLCH -> sRGB conversion.
pub fn oklch_to_rgb(ok_l: f64, c: f64, h_deg: f64) -> (u8, u8, u8) {
    let rad = h_deg.to_radians();
    let ok_a = c * rad.cos();
    let ok_b = c * rad.sin();

    let l_ = ok_l + 0.396_337_777_4 * ok_a + 0.215_803_757_3 * ok_b;
    let m_ = ok_l - 0.105_561_345_8 * ok_a - 0.063_854_172_8 * ok_b;
    let s_ = ok_l - 0.089_484_177_5 * ok_a - 1.291_485_548_0 * ok_b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let lr = 4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s;
    let lg = -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s;
    let lb = -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s;

    (linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb))
}

// ============================================================================
// 4. World Timezone Math (`time in tokyo`, `15:00 utc to est`)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct TimezoneEntry {
    pub aliases: &'static [&'static str],
    pub city: &'static str,
    pub abbr: &'static str,
    pub utc_offset_mins: i32,
}

const TIMEZONES: &[TimezoneEntry] = &[
    TimezoneEntry {
        aliases: &["utc", "gmt", "zulu"],
        city: "UTC",
        abbr: "UTC",
        utc_offset_mins: 0,
    },
    TimezoneEntry {
        aliases: &["london", "uk", "britain", "dublin", "lisbon"],
        city: "London",
        abbr: "GMT",
        utc_offset_mins: 0,
    },
    TimezoneEntry {
        aliases: &["bst"],
        city: "London (BST)",
        abbr: "BST",
        utc_offset_mins: 60,
    },
    TimezoneEntry {
        aliases: &["reykjavik", "iceland"],
        city: "Reykjavik",
        abbr: "GMT",
        utc_offset_mins: 0,
    },
    TimezoneEntry {
        aliases: &[
            "paris",
            "berlin",
            "amsterdam",
            "madrid",
            "rome",
            "zurich",
            "stockholm",
            "warsaw",
            "vienna",
            "prague",
            "cet",
        ],
        city: "Central Europe",
        abbr: "CET",
        utc_offset_mins: 60,
    },
    TimezoneEntry {
        aliases: &["cest"],
        city: "Central Europe (CEST)",
        abbr: "CEST",
        utc_offset_mins: 120,
    },
    TimezoneEntry {
        aliases: &[
            "cairo",
            "athens",
            "helsinki",
            "bucharest",
            "johannesburg",
            "kyiv",
            "eet",
        ],
        city: "Eastern Europe",
        abbr: "EET",
        utc_offset_mins: 120,
    },
    TimezoneEntry {
        aliases: &["istanbul", "moscow", "riyadh", "nairobi", "msk"],
        city: "Moscow / Istanbul",
        abbr: "UTC+3",
        utc_offset_mins: 180,
    },
    TimezoneEntry {
        aliases: &["dubai", "abu dhabi", "gst"],
        city: "Dubai",
        abbr: "GST",
        utc_offset_mins: 240,
    },
    TimezoneEntry {
        aliases: &["karachi", "pkt"],
        city: "Karachi",
        abbr: "PKT",
        utc_offset_mins: 300,
    },
    TimezoneEntry {
        aliases: &["mumbai", "delhi", "bengaluru", "bangalore", "india", "ist"],
        city: "India",
        abbr: "IST",
        utc_offset_mins: 330,
    },
    TimezoneEntry {
        aliases: &["kathmandu", "nepal"],
        city: "Kathmandu",
        abbr: "NPT",
        utc_offset_mins: 345,
    },
    TimezoneEntry {
        aliases: &["bangkok", "jakarta", "hanoi", "ict"],
        city: "Bangkok",
        abbr: "ICT",
        utc_offset_mins: 420,
    },
    TimezoneEntry {
        aliases: &[
            "singapore",
            "hong kong",
            "taipei",
            "shanghai",
            "beijing",
            "perth",
            "manila",
            "sgt",
            "hkt",
            "cst-cn",
        ],
        city: "Singapore / Taipei",
        abbr: "UTC+8",
        utc_offset_mins: 480,
    },
    TimezoneEntry {
        aliases: &["tokyo", "osaka", "japan", "jst"],
        city: "Tokyo",
        abbr: "JST",
        utc_offset_mins: 540,
    },
    TimezoneEntry {
        aliases: &["seoul", "korea", "kst"],
        city: "Seoul",
        abbr: "KST",
        utc_offset_mins: 540,
    },
    TimezoneEntry {
        aliases: &["adelaide", "acst"],
        city: "Adelaide",
        abbr: "ACST",
        utc_offset_mins: 570,
    },
    TimezoneEntry {
        aliases: &["sydney", "melbourne", "brisbane", "aest"],
        city: "Sydney",
        abbr: "AEST",
        utc_offset_mins: 600,
    },
    TimezoneEntry {
        aliases: &["auckland", "wellington", "nz", "nzst"],
        city: "Auckland",
        abbr: "NZST",
        utc_offset_mins: 720,
    },
    TimezoneEntry {
        aliases: &[
            "new york", "nyc", "boston", "miami", "toronto", "montreal", "est",
        ],
        city: "New York",
        abbr: "EST",
        utc_offset_mins: -300,
    },
    TimezoneEntry {
        aliases: &["edt"],
        city: "New York (EDT)",
        abbr: "EDT",
        utc_offset_mins: -240,
    },
    TimezoneEntry {
        aliases: &[
            "chicago",
            "austin",
            "dallas",
            "houston",
            "mexico city",
            "cst",
        ],
        city: "Chicago",
        abbr: "CST",
        utc_offset_mins: -360,
    },
    TimezoneEntry {
        aliases: &["cdt"],
        city: "Chicago (CDT)",
        abbr: "CDT",
        utc_offset_mins: -300,
    },
    TimezoneEntry {
        aliases: &["denver", "phoenix", "salt lake", "mst"],
        city: "Denver",
        abbr: "MST",
        utc_offset_mins: -420,
    },
    TimezoneEntry {
        aliases: &["mdt"],
        city: "Denver (MDT)",
        abbr: "MDT",
        utc_offset_mins: -360,
    },
    TimezoneEntry {
        aliases: &[
            "san francisco",
            "sf",
            "los angeles",
            "la",
            "seattle",
            "vancouver",
            "pst",
        ],
        city: "San Francisco",
        abbr: "PST",
        utc_offset_mins: -480,
    },
    TimezoneEntry {
        aliases: &["pdt"],
        city: "San Francisco (PDT)",
        abbr: "PDT",
        utc_offset_mins: -420,
    },
    TimezoneEntry {
        aliases: &["anchorage", "alaska", "akst"],
        city: "Anchorage",
        abbr: "AKST",
        utc_offset_mins: -540,
    },
    TimezoneEntry {
        aliases: &["honolulu", "hawaii", "hst"],
        city: "Honolulu",
        abbr: "HST",
        utc_offset_mins: -600,
    },
    TimezoneEntry {
        aliases: &["sao paulo", "rio", "buenos aires", "brt"],
        city: "São Paulo",
        abbr: "BRT",
        utc_offset_mins: -180,
    },
];

pub fn lookup_timezone(name: &str) -> Option<&'static TimezoneEntry> {
    let needle = name.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    TIMEZONES
        .iter()
        .find(|tz| tz.aliases.iter().any(|&a| a == needle))
}

/// Evaluates `time in <city>` and `<HH:MM> <tz1> to <tz2>`.
pub fn eval_timezone(input: &str, now_utc_secs: i64) -> Option<EvalAnswer> {
    let lower = input.trim().to_ascii_lowercase();

    // Form 1: "time in <city>" / "time <city>"
    if let Some(place) = lower
        .strip_prefix("time in ")
        .or_else(|| lower.strip_prefix("current time in "))
        .or_else(|| lower.strip_prefix("time at "))
    {
        let tz = lookup_timezone(place)?;
        let local_secs = now_utc_secs + i64::from(tz.utc_offset_mins) * 60;
        let (y, m, d, hh, mm, ss, wd) = epoch_secs_to_civil(local_secs);
        let display_city = if place.trim().len() >= 3 {
            title_case(place.trim())
        } else {
            tz.city.to_owned()
        };
        let primary = format!("{hh:02}:{mm:02} {}", tz.abbr);
        let offset_str = format_utc_offset(tz.utc_offset_mins);
        let secondary = format!(
            "{display_city} · {wd}, {y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} ({offset_str})"
        );
        return Some(EvalAnswer {
            kind: EvalKind::Timezone,
            expression: format!("Time in {display_city}"),
            primary: primary.clone(),
            secondary,
            copy_text: primary,
            badge: EvalKind::Timezone.badge().into(),
            swatch_argb: None,
        });
    }

    // Form 2: "15:00 utc to tokyo"
    if let Some((left, right)) = split_conversion_phrase(input) {
        let mut parts = left.split_whitespace();
        let time_part = parts.next()?;
        let from_zone_raw: Vec<&str> = parts.collect();
        if from_zone_raw.is_empty() {
            return None;
        }
        let (src_h, src_m) = parse_hhmm(time_part)?;
        let from_tz = lookup_timezone(&from_zone_raw.join(" "))?;
        let to_tz = lookup_timezone(right)?;

        let src_total_mins = i32::from(src_h) * 60 + i32::from(src_m);
        let diff_mins = to_tz.utc_offset_mins - from_tz.utc_offset_mins;
        let dst_raw_mins = src_total_mins + diff_mins;
        let day_shift = dst_raw_mins.div_euclid(1440);
        let dst_mod = dst_raw_mins.rem_euclid(1440);
        let dst_h = dst_mod / 60;
        let dst_m = dst_mod % 60;
        let shift_suffix = match day_shift {
            0 => String::new(),
            d if d > 0 => format!(" (+{d}d)"),
            d => format!(" ({d}d)"),
        };
        let primary = format!("{dst_h:02}:{dst_m:02} {}{shift_suffix}", to_tz.abbr);
        let secondary = format!(
            "{src_h:02}:{src_m:02} {} ({}) → {} ({})",
            from_tz.abbr,
            format_utc_offset(from_tz.utc_offset_mins),
            to_tz.city,
            format_utc_offset(to_tz.utc_offset_mins),
        );
        return Some(EvalAnswer {
            kind: EvalKind::Timezone,
            expression: input.trim().to_owned(),
            primary: primary.clone(),
            secondary,
            copy_text: primary,
            badge: EvalKind::Timezone.badge().into(),
            swatch_argb: None,
        });
    }

    None
}

fn parse_hhmm(raw: &str) -> Option<(u8, u8)> {
    let lower = raw.trim().to_ascii_lowercase();
    let (core, is_pm, has_ampm) = if let Some(s) = lower.strip_suffix("pm") {
        (s, true, true)
    } else if let Some(s) = lower.strip_suffix("am") {
        (s, false, true)
    } else {
        (lower.as_str(), false, false)
    };
    let (h_str, m_str) = match core.split_once(':') {
        Some((h, m)) => (h, m),
        None if has_ampm => (core, "0"),
        None => return None,
    };
    let mut h = h_str.parse::<u8>().ok()?;
    let m = m_str.parse::<u8>().ok()?;
    if m >= 60 {
        return None;
    }
    if has_ampm {
        if !(1..=12).contains(&h) {
            return None;
        }
        if is_pm && h != 12 {
            h += 12;
        } else if !is_pm && h == 12 {
            h = 0;
        }
    } else if h >= 24 {
        return None;
    }
    Some((h, m))
}

fn format_utc_offset(mins: i32) -> String {
    let sign = if mins >= 0 { '+' } else { '-' };
    let abs = mins.abs();
    let h = abs / 60;
    let m = abs % 60;
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

/// Howard Hinnant's exact civil date conversion from signed Unix epoch seconds.
pub fn epoch_secs_to_civil(epoch_secs: i64) -> (i64, u32, u32, u32, u32, u32, &'static str) {
    let days = epoch_secs.div_euclid(86_400);
    let secs_of_day = epoch_secs.rem_euclid(86_400) as u32;
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    let ss = secs_of_day % 60;

    // 1970-01-01 was Thursday (index 4).
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let wd = WEEKDAYS[(days + 4).rem_euclid(7) as usize];

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + i64::from(m <= 2);
    (year, m, d, hh, mm, ss, wd)
}

// ============================================================================
// 5. Offline + Daily-Cached ECB Currency Converter (`420 usd to eur`)
// ============================================================================

/// Currency exchange table anchored on EUR (`1 EUR = rate[CODE]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurrencyTable {
    pub updated_date: String,
    pub fetched_epoch_secs: u64,
    pub source: String,
    pub eur_rates: BTreeMap<String, f64>,
}

impl Default for CurrencyTable {
    fn default() -> Self {
        Self::bundled_offline()
    }
}

impl CurrencyTable {
    /// Curated offline ECB reference rates so currency math works instantly with zero network.
    pub fn bundled_offline() -> Self {
        let mut r = BTreeMap::new();
        for (code, rate) in [
            ("EUR", 1.0),
            ("USD", 1.0850),
            ("GBP", 0.8540),
            ("JPY", 163.50),
            ("CHF", 0.9480),
            ("CAD", 1.5100),
            ("AUD", 1.6520),
            ("NZD", 1.8150),
            ("CNY", 7.8600),
            ("HKD", 8.4500),
            ("SGD", 1.4520),
            ("KRW", 1495.0),
            ("INR", 91.40),
            ("BRL", 6.18),
            ("MXN", 21.40),
            ("SEK", 11.42),
            ("NOK", 11.78),
            ("DKK", 7.458),
            ("PLN", 4.315),
            ("CZK", 25.28),
            ("HUF", 404.5),
            ("TRY", 37.20),
            ("ZAR", 19.65),
            ("AED", 3.985),
            ("SAR", 4.069),
            ("THB", 37.10),
            ("TWD", 34.90),
            ("IDR", 17150.0),
            ("MYR", 4.78),
            ("PHP", 63.10),
            ("ILS", 4.02),
            ("VND", 27450.0),
        ] {
            r.insert(code.to_owned(), rate);
        }
        Self {
            updated_date: "bundled-baseline".into(),
            fetched_epoch_secs: 0,
            source: "ECB offline baseline".into(),
            eur_rates: r,
        }
    }

    pub fn cache_path() -> PathBuf {
        shell::data_file(ECB_CACHE_FILENAME)
    }

    pub fn load_or_default() -> Self {
        Self::load_from(&Self::cache_path()).unwrap_or_else(|_| Self::bundled_offline())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, json.as_bytes())
    }

    /// True if the cached table is older than 24 hours.
    pub fn is_stale(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs.saturating_sub(self.fetched_epoch_secs) >= 86_400
    }

    pub fn convert(&self, amount: f64, from_code: &str, to_code: &str) -> Option<f64> {
        let from = normalize_currency_code(from_code)?;
        let to = normalize_currency_code(to_code)?;
        let from_rate = *self.eur_rates.get(from)?;
        let to_rate = *self.eur_rates.get(to)?;
        if from_rate <= 0.0 || to_rate <= 0.0 {
            return None;
        }
        Some(amount / from_rate * to_rate)
    }

    /// Parses ECB `eurofxref-daily.xml` payload without any external XML dependency.
    pub fn parse_ecb_xml(xml: &str, now_epoch_secs: u64) -> Option<Self> {
        let mut table = Self::bundled_offline();
        let mut parsed_count = 0usize;
        let mut date = String::new();

        for segment in xml.split("<Cube ") {
            if date.is_empty() {
                if let Some(t) = extract_xml_attr(segment, "time") {
                    date = t.to_owned();
                }
            }
            if let (Some(curr), Some(rate_str)) = (
                extract_xml_attr(segment, "currency"),
                extract_xml_attr(segment, "rate"),
            ) {
                if let Ok(rate) = rate_str.parse::<f64>() {
                    if rate.is_finite() && rate > 0.0 {
                        table.eur_rates.insert(curr.to_ascii_uppercase(), rate);
                        parsed_count += 1;
                    }
                }
            }
        }
        if parsed_count < 5 {
            return None;
        }
        table.updated_date = if date.is_empty() {
            "latest".into()
        } else {
            date
        };
        table.fetched_epoch_secs = now_epoch_secs;
        table.source = "ECB daily XML".into();
        Some(table)
    }

    /// Refreshes rates via WinHTTP against ECB's official daily XML endpoint with safe fallback.
    pub fn refresh_from_ecb_winhttp() -> Result<Self, String> {
        let bytes = fetch_https_winhttp(ECB_DAILY_HOST, ECB_DAILY_PATH, MAX_ECB_XML_BYTES)?;
        let xml = String::from_utf8(bytes).map_err(|e| format!("invalid UTF-8 XML: {e}"))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let table = Self::parse_ecb_xml(&xml, now)
            .ok_or_else(|| "failed to parse ECB daily XML rates".to_owned())?;
        let _ = table.save_to(&Self::cache_path());
        Ok(table)
    }
}

fn extract_xml_attr<'a>(fragment: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['\'', '"'] {
        let needle = format!("{name}={quote}");
        if let Some(idx) = fragment.find(&needle) {
            let rest = &fragment[idx + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(&rest[..end]);
            }
        }
    }
    None
}

fn normalize_currency_code(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "EUR" | "€" | "EURO" | "EUROS" => Some("EUR"),
        "USD" | "$" | "DOLLAR" | "DOLLARS" => Some("USD"),
        "GBP" | "£" | "POUND" | "POUNDS" => Some("GBP"),
        "JPY" | "¥" | "YEN" => Some("JPY"),
        "CHF" => Some("CHF"),
        "CAD" => Some("CAD"),
        "AUD" => Some("AUD"),
        "NZD" => Some("NZD"),
        "CNY" | "RMB" => Some("CNY"),
        "HKD" => Some("HKD"),
        "SGD" => Some("SGD"),
        "KRW" | "₩" => Some("KRW"),
        "INR" | "₹" => Some("INR"),
        "BRL" => Some("BRL"),
        "MXN" => Some("MXN"),
        "SEK" => Some("SEK"),
        "NOK" => Some("NOK"),
        "DKK" => Some("DKK"),
        "PLN" => Some("PLN"),
        "CZK" => Some("CZK"),
        "HUF" => Some("HUF"),
        "TRY" => Some("TRY"),
        "ZAR" => Some("ZAR"),
        "AED" => Some("AED"),
        "SAR" => Some("SAR"),
        "THB" => Some("THB"),
        "TWD" => Some("TWD"),
        "IDR" => Some("IDR"),
        "MYR" => Some("MYR"),
        "PHP" => Some("PHP"),
        "ILS" => Some("ILS"),
        "VND" => Some("VND"),
        _ => None,
    }
}

/// Evaluates currency conversions like `420 usd to eur` or `$120 in jpy`.
pub fn eval_currency(input: &str, rates: &CurrencyTable) -> Option<EvalAnswer> {
    let (left, right) = split_conversion_phrase(input)?;
    let to_code = normalize_currency_code(right)?;

    let (amount, from_code) = if let Some(rest) = left.strip_prefix('$') {
        (rest.trim().replace(',', "").parse::<f64>().ok()?, "USD")
    } else if let Some(rest) = left.strip_prefix('€') {
        (rest.trim().replace(',', "").parse::<f64>().ok()?, "EUR")
    } else if let Some(rest) = left.strip_prefix('£') {
        (rest.trim().replace(',', "").parse::<f64>().ok()?, "GBP")
    } else if let Some(rest) = left.strip_prefix('¥') {
        (rest.trim().replace(',', "").parse::<f64>().ok()?, "JPY")
    } else {
        let (val, unit) = split_number_and_unit(left)?;
        (val, normalize_currency_code(unit)?)
    };

    let converted = rates.convert(amount, from_code, to_code)?;
    let decimals = if matches!(to_code, "JPY" | "KRW" | "VND" | "IDR") {
        0
    } else {
        2
    };
    let formatted_val = format!("{converted:.decimals$}");
    let primary = format!("{formatted_val} {to_code}");
    let unit_rate = rates.convert(1.0, from_code, to_code)?;
    let secondary = format!(
        "1 {from_code} = {unit_rate:.4} {to_code} · {} ({})",
        rates.source, rates.updated_date
    );
    Some(EvalAnswer {
        kind: EvalKind::Currency,
        expression: format!("{} {from_code} → {to_code}", format_number(amount)),
        primary: primary.clone(),
        secondary,
        copy_text: formatted_val,
        badge: EvalKind::Currency.badge().into(),
        swatch_argb: None,
    })
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn open(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn fetch_https_winhttp(host: PCWSTR, path: PCWSTR, limit: usize) -> Result<Vec<u8>, String> {
    unsafe {
        let session = WinHttpHandle::open(WinHttpOpen(
            w!("GlintPalette/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| "WinHttpOpen failed".to_owned())?;

        let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        let _ = WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&tls.to_ne_bytes()),
        );
        WinHttpSetTimeouts(session.0, 4000, 5000, 5000, 8000)
            .map_err(|e| format!("WinHttpSetTimeouts: {e}"))?;

        let conn = WinHttpHandle::open(WinHttpConnect(session.0, host, 443, 0))
            .ok_or_else(|| "WinHttpConnect failed".to_owned())?;
        let req = WinHttpHandle::open(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            path,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        ))
        .ok_or_else(|| "WinHttpOpenRequest failed".to_owned())?;

        let flags = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&flags.to_ne_bytes()),
        );
        WinHttpSendRequest(req.0, None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(req.0, ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;

        let mut status = 0u32;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut status_len,
            ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders: {e}"))?;
        if status != 200 {
            return Err(format!("HTTP status {status}"));
        }

        let mut out = Vec::with_capacity(8192);
        let mut chunk = [0u8; 8192];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
            if read == 0 {
                break;
            }
            if out.len() + read as usize > limit {
                return Err("response exceeded max limit".into());
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(out)
    }
}

// ============================================================================
// Formatting Helpers
// ============================================================================

pub fn format_number(v: f64) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e15 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".into()
    } else {
        trimmed.to_owned()
    }
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursive_descent_math_parser_accuracy() {
        let rates = CurrencyTable::bundled_offline();
        assert_eq!(evaluate_query("2 + 3 * 4", &rates).unwrap().primary, "14");
        assert_eq!(evaluate_query("(2 + 3) * 4", &rates).unwrap().primary, "20");
        assert_eq!(evaluate_query("2^3^2", &rates).unwrap().primary, "512"); // right-associative
        assert_eq!(
            evaluate_query("18% of 2450", &rates).unwrap().primary,
            "441"
        );
        assert_eq!(
            evaluate_query("2450 + 10%", &rates).unwrap().primary,
            "2695"
        );
        assert_eq!(
            evaluate_query("15% off 200", &rates).unwrap().primary,
            "170"
        );
        assert_eq!(
            evaluate_query("sqrt(144) + 2(3+4)", &rates)
                .unwrap()
                .primary,
            "26"
        );
        assert_eq!(evaluate_query("17 % 5", &rates).unwrap().primary, "2");
        assert_eq!(evaluate_query("ln(e)", &rates).unwrap().primary, "1");
        assert_eq!(
            evaluate_query("cos(0) + sin(0)", &rates).unwrap().primary,
            "1"
        );
        assert!(evaluate_query("10 / 0", &rates).is_none());
        assert!(evaluate_query("42", &rates).is_none()); // bare number shouldn't trigger calc card
    }

    #[test]
    fn unit_conversions_cover_css_length_temp_mass_and_data() {
        let rates = CurrencyTable::bundled_offline();
        assert_eq!(
            evaluate_query("320px to rem", &rates).unwrap().primary,
            "20 rem"
        );
        assert_eq!(
            evaluate_query("2.5 rem to px", &rates).unwrap().primary,
            "40 px"
        );
        assert_eq!(
            evaluate_query("100 c to f", &rates).unwrap().primary,
            "212 °F"
        );
        assert_eq!(evaluate_query("32 f to c", &rates).unwrap().primary, "0 °C");
        assert_eq!(
            evaluate_query("10 km to mi", &rates).unwrap().primary,
            "6.213712 mi"
        );
        assert_eq!(
            evaluate_query("10 kg to lb", &rates).unwrap().primary,
            "22.046226 lb"
        );
        assert_eq!(
            evaluate_query("1 gib to mib", &rates).unwrap().primary,
            "1024 MiB"
        );
        assert_eq!(
            evaluate_query("1 gb to mib", &rates).unwrap().primary,
            "953.674316 MiB"
        );
    }

    #[test]
    fn color_and_base_conversions_round_trip_oklch_hsl_hex_and_bin() {
        let rates = CurrencyTable::bundled_offline();
        let hex_ans = evaluate_query("#7CC6FF", &rates).unwrap();
        assert_eq!(hex_ans.kind, EvalKind::ColorConversion);
        assert_eq!(hex_ans.primary, "rgb(124, 198, 255)");
        assert_eq!(hex_ans.swatch_argb, Some(0xff7c_c6ff));
        assert!(hex_ans.secondary.contains("oklch("));

        let (ol, oc, oh) = rgb_to_oklch(124, 198, 255);
        let (rr, gg, bb) = oklch_to_rgb(ol, oc, oh);
        assert!((i16::from(rr) - 124).abs() <= 1);
        assert!((i16::from(gg) - 198).abs() <= 1);
        assert!((i16::from(bb) - 255).abs() <= 1);

        let to_oklch = evaluate_query("#7CC6FF to oklch", &rates).unwrap();
        assert!(to_oklch.primary.starts_with("oklch("));
        let from_hsl = evaluate_query("hsl(206, 100%, 74%) to hex", &rates).unwrap();
        assert!(from_hsl.primary.starts_with('#'));

        assert_eq!(
            evaluate_query("255 to hex", &rates).unwrap().primary,
            "0xFF"
        );
        assert_eq!(
            evaluate_query("0xff to bin", &rates).unwrap().primary,
            "0b11111111"
        );
        assert_eq!(
            evaluate_query("0b101010 to dec", &rates).unwrap().primary,
            "42"
        );
    }

    #[test]
    fn timezone_and_ecb_currency_evaluators_are_exact() {
        let rates = CurrencyTable::bundled_offline();
        // Fixed UTC epoch: 2026-12-18 12:00:00 UTC -> 21:00 JST in Tokyo.
        let fixed_utc = 1_797_595_200i64;
        let tokyo = evaluate_query_at("time in tokyo", fixed_utc, &rates).unwrap();
        assert_eq!(tokyo.kind, EvalKind::Timezone);
        assert_eq!(tokyo.primary, "21:00 JST");
        assert!(tokyo.secondary.contains("2026-12-18"));

        let conv = evaluate_query_at("18:00 utc to tokyo", fixed_utc, &rates).unwrap();
        assert_eq!(conv.primary, "03:00 JST (+1d)");

        let fx = evaluate_query("420 usd to eur", &rates).unwrap();
        assert_eq!(fx.kind, EvalKind::Currency);
        let expected = format!("{:.2} EUR", 420.0 / 1.0850);
        assert_eq!(fx.primary, expected);

        // Verify ECB XML parsing updates rates accurately.
        let sample_xml = r#"<Cube><Cube time='2026-12-18'>
            <Cube currency='USD' rate='1.1000'/>
            <Cube currency='GBP' rate='0.8500'/>
            <Cube currency='JPY' rate='165.00'/>
            <Cube currency='CHF' rate='0.9500'/>
            <Cube currency='CAD' rate='1.5000'/>
        </Cube></Cube>"#;
        let parsed = CurrencyTable::parse_ecb_xml(sample_xml, 1_797_595_200).unwrap();
        assert_eq!(parsed.updated_date, "2026-12-18");
        assert!((parsed.convert(110.0, "USD", "EUR").unwrap() - 100.0).abs() < 1e-9);
    }
}
