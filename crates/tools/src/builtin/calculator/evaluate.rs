//! Port of `pkg/tools/builtin/calculator/evaluate.go`: exact rational
//! arithmetic behind a recursive-descent parser over `+ - * / % ^`,
//! parentheses and scientific notation — no floating point, no code
//! execution. `Rat` mirrors `math/big.Rat` (normalized: denominator
//! positive, numerator/denominator coprime) including the Go
//! `FloatPrec`/`FloatString`/`RatString`/`SetString` semantics the
//! toolset relies on.

use num_bigint::{BigInt, Sign};
use ruagent_core::context::Context;

/// Go `maxExpressionBytes`.
pub(super) const MAX_EXPRESSION_BYTES: usize = 8192;
/// Go `maxDepth`.
pub(super) const MAX_DEPTH: usize = 64;
/// Go `maxBits`.
const MAX_BITS: i64 = 4096;
/// Go `maxExponent`.
const MAX_EXPONENT: i64 = 1024;

/// Go error values: `context.Canceled` stays distinguishable (the Go test
/// uses `ErrorIs`); everything else is a `fmt.Errorf`/`errors.New` message.
#[derive(Debug)]
pub(super) enum EvalError {
    /// Go `context.Canceled`.
    Cancelled,
    Msg(String),
}

impl EvalError {
    fn msg(message: impl Into<String>) -> Self {
        EvalError::Msg(message.into())
    }
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Go `context.Canceled.Error()`.
            EvalError::Cancelled => f.write_str("context canceled"),
            EvalError::Msg(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for EvalError {}

/// Go `*big.Rat`: `num/den` with `den > 0` and `gcd(num, den) = 1`, the
/// invariant `big.Rat` maintains on every operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Rat {
    num: BigInt,
    den: BigInt,
}

fn is_zero_int(value: &BigInt) -> bool {
    value.sign() == Sign::NoSign
}

/// `|value|` without pulling `num-traits` into the dependency surface.
fn abs(value: &BigInt) -> BigInt {
    if value.sign() == Sign::Minus {
        -value
    } else {
        value.clone()
    }
}

/// Euclidean gcd over absolute values (num-bigint's `Integer::gcd` needs
/// the `num-integer` trait in scope; this keeps the dependency surface at
/// `num-bigint` alone).
fn gcd(a: &BigInt, b: &BigInt) -> BigInt {
    let (mut a, mut b) = (abs(a), abs(b));
    while !is_zero_int(&b) {
        let t = &a % &b;
        a = b;
        b = t;
    }
    a
}

/// Restores the `big.Rat` normalization invariant: positive denominator,
/// coprime parts. `den` must not be zero (Go panics on a zero denominator
/// just the same).
fn normalize(num: BigInt, den: BigInt) -> Rat {
    debug_assert!(!is_zero_int(&den), "zero denominator");
    let (mut num, mut den) = if den.sign() == Sign::Minus {
        (-num, -den)
    } else {
        (num, den)
    };
    let g = gcd(&num, &den);
    if g != BigInt::from(1) {
        num /= &g;
        den /= &g;
    }
    Rat { num, den }
}

impl Rat {
    fn from_integer(num: BigInt) -> Self {
        normalize(num, BigInt::from(1))
    }

    fn numerator(&self) -> &BigInt {
        &self.num
    }

    fn denominator(&self) -> &BigInt {
        &self.den
    }

    /// Go `Sign() == 0`.
    fn is_zero(&self) -> bool {
        is_zero_int(&self.num)
    }

    /// Go `IsInt()`.
    fn is_int(&self) -> bool {
        self.den == BigInt::from(1)
    }

    /// Go `Neg`.
    fn neg(&self) -> Self {
        // The invariant survives: den stays positive, gcd(-a, b) = gcd(a, b).
        Rat {
            num: -self.num.clone(),
            den: self.den.clone(),
        }
    }

    /// Go `Inv`. The caller must have ruled out a zero base.
    fn invert(&self) -> Self {
        normalize(self.den.clone(), self.num.clone())
    }

    /// Go `Add`.
    fn add(&self, other: &Rat) -> Self {
        normalize(
            &self.num * &other.den + &other.num * &self.den,
            &self.den * &other.den,
        )
    }

    /// Go `Sub`.
    fn sub(&self, other: &Rat) -> Self {
        normalize(
            &self.num * &other.den - &other.num * &self.den,
            &self.den * &other.den,
        )
    }

    /// Go `Mul`.
    fn mul(&self, other: &Rat) -> Self {
        normalize(&self.num * &other.num, &self.den * &other.den)
    }

    /// Go `Quo`; the caller must have ruled out a zero divisor.
    fn quo(&self, other: &Rat) -> Self {
        debug_assert!(!other.is_zero(), "division by zero");
        normalize(&self.num * &other.den, &self.den * &other.num)
    }

    /// Go `Cmp`: both normalized (den > 0), so cross-multiplication
    /// preserves the order. Only the parity tests reuse it (Go
    /// `TestExactResultsCanBeReused`).
    #[cfg(test)]
    pub(super) fn cmp(&self, other: &Rat) -> std::cmp::Ordering {
        (&self.num * &other.den).cmp(&(&other.num * &self.den))
    }

    /// Go `RatString`: "a/b" when b != 1, "a" when b == 1.
    pub(super) fn rat_string(&self) -> String {
        if self.is_int() {
            self.num.to_str_radix(10)
        } else {
            format!("{}/{}", self.num, self.den)
        }
    }

    /// Go `FloatPrec`: the number `n` of non-repeating digits immediately
    /// following the decimal point; `exact` reports whether `n` fractional
    /// digits represent the value exactly (the expansion terminates, i.e.
    /// the denominator has no prime factors besides 2 and 5). Go counts
    /// factors of 2 via trailing zero bits and of 5 via a power table;
    /// repeated division reaches the same `(n, exact)`.
    pub(super) fn float_prec(&self) -> (usize, bool) {
        let two = BigInt::from(2);
        let five = BigInt::from(5);
        // Normalized invariant: den > 0.
        let mut q = self.den.clone();
        let mut p2 = 0usize;
        while &q % &two == BigInt::from(0) {
            q /= &two;
            p2 += 1;
        }
        let mut p5 = 0usize;
        while &q % &five == BigInt::from(0) {
            q /= &five;
            p5 += 1;
        }
        (p2.max(p5), q == BigInt::from(1))
    }

    /// Go `FloatString`: decimal form with `prec` digits after the radix
    /// point, last digit rounded to nearest with halves away from zero
    /// (the magnitude is scaled and rounded; the sign is reattached after).
    pub(super) fn float_string(&self, prec: usize) -> String {
        if self.is_int() {
            let mut out = self.num.to_str_radix(10);
            if prec > 0 {
                out.push('.');
                for _ in 0..prec {
                    out.push('0');
                }
            }
            return out;
        }

        let num_abs = abs(&self.num);
        let den = &self.den; // normalized: positive
        let mut q = &num_abs / den;
        let mut r = &num_abs % den;
        let ten = BigInt::from(10);
        let p = if prec > 0 {
            ten.pow(prec as u32)
        } else {
            BigInt::from(1)
        };
        r *= &p;
        let mut frac = &r / den;
        let rem = &r % den;

        // see if we need to round up
        let dbl = &rem + &rem;
        if *den <= dbl {
            frac += BigInt::from(1);
            if frac >= p {
                q += BigInt::from(1);
                frac -= &p;
            }
        }

        let mut out = String::new();
        if self.num.sign() == Sign::Minus {
            out.push('-');
        }
        out.push_str(&q.to_str_radix(10));
        if prec > 0 {
            out.push('.');
            let rs = frac.to_str_radix(10);
            for _ in rs.len()..prec {
                out.push('0');
            }
            out.push_str(&rs);
        }
        out
    }
}

/// Go `new(big.Rat).SetString(token)`, restricted to the decimal shapes the
/// parser scans: `[0-9]*\.?[0-9]*([eE][+-]?[0-9]*)?` (non-empty, never a
/// bare "."), with the exponent already range-validated by the caller.
fn parse_decimal(token: &str) -> Option<Rat> {
    let (mantissa, exp_str) = match token.find(['e', 'E']) {
        Some(i) => (&token[..i], &token[i + 1..]),
        None => (token, ""),
    };
    // Go `strconv.Atoi` on the exponent substring (sign allowed).
    let exp: i64 = if exp_str.is_empty() {
        0
    } else {
        exp_str.parse().ok()?
    };
    debug_assert!(
        (-MAX_EXPONENT..=MAX_EXPONENT).contains(&exp),
        "exponent range validated by the parser"
    );
    let (int_part, frac_part) = match mantissa.find('.') {
        Some(i) => (&mantissa[..i], &mantissa[i + 1..]),
        None => (mantissa, ""),
    };
    let digits = format!("{int_part}{frac_part}");
    if digits.is_empty() {
        return None;
    }
    let num: BigInt = digits.parse().ok()?;
    let ten = BigInt::from(10);
    let mut value = normalize(num, ten.pow(frac_part.len() as u32));
    if exp >= 0 {
        value = value.mul(&Rat::from_integer(ten.pow(exp as u32)));
    } else {
        value = value.quo(&Rat::from_integer(ten.pow((-exp) as u32)));
    }
    Some(value)
}

/// Go `checkSize`: both parts of the normalized value stay within `maxBits`.
pub(super) fn check_size(value: &Rat) -> Result<(), EvalError> {
    if value.numerator().bits() as i64 > MAX_BITS || value.denominator().bits() as i64 > MAX_BITS {
        return Err(EvalError::msg("value exceeds calculator size limit"));
    }
    Ok(())
}

/// Go `power`: integer exponent in ±`maxExponent`, right-associativity
/// supplied by the caller (the exponent is parsed as unary).
pub(super) fn power(base: &Rat, exponent: &Rat) -> Result<Rat, EvalError> {
    let exp_err = || EvalError::msg("power exponent must be an integer between -1024 and 1024");
    if !exponent.is_int() {
        return Err(exp_err());
    }
    // Go `exponent.Num().IsInt64()`: an exponent that does not fit i64 is
    // outside ±1024 anyway, so the parse sentinel lands in the same error.
    let n: i64 = exponent
        .numerator()
        .to_str_radix(10)
        .parse()
        .unwrap_or(i64::MAX);
    if !(-MAX_EXPONENT..=MAX_EXPONENT).contains(&n) {
        return Err(exp_err());
    }
    if base.is_zero() && n <= 0 {
        return Err(EvalError::msg(
            "zero cannot be raised to a zero or negative power",
        ));
    }
    let mut base = base.clone();
    let mut n = n;
    if n < 0 {
        base = base.invert();
        n = -n;
    }
    // Bound allocation before exponentiation, not just the resulting value.
    if (base.numerator().bits() as i64) * n > MAX_BITS
        || (base.denominator().bits() as i64) * n > MAX_BITS
    {
        return Err(EvalError::msg("power exceeds calculator size limit"));
    }
    let e = n as u32;
    let value = normalize(base.numerator().pow(e), base.denominator().pow(e));
    check_size(&value)?;
    Ok(value)
}

/// Go `evaluate`: entry point with the cancellation and length guards.
pub(super) fn evaluate(ctx: &Context, expression: &str) -> Result<Rat, EvalError> {
    if ctx.is_cancelled() {
        return Err(EvalError::Cancelled);
    }
    if expression.len() > MAX_EXPRESSION_BYTES {
        return Err(EvalError::msg(format!(
            "expression exceeds {} bytes",
            MAX_EXPRESSION_BYTES
        )));
    }
    let mut p = Parser {
        input: expression.to_string(),
        pos: 0,
        depth: 0,
    };
    let value = p.sum(ctx)?;
    p.skip_space();
    if p.pos != p.input.len() {
        return Err(EvalError::msg(format!(
            "unexpected character at position {}; use only numbers, parentheses, +, -, *, /, % and ^",
            p.pos + 1
        )));
    }
    Ok(value)
}

/// Go `parser`: byte-oriented scan like the Go original (the accepted
/// character set is ASCII; anything else ends in "unexpected character").
struct Parser {
    input: String,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn byte_at(&self, pos: usize) -> Option<u8> {
        self.input.as_bytes().get(pos).copied()
    }

    /// Byte slice as text; tokens only ever contain ASCII (digits, '.',
    /// 'e'/'E', sign), so the range always lands on char boundaries and
    /// `get` cannot return `None`.
    fn slice(&self, start: usize, end: usize) -> &str {
        self.input.get(start..end).unwrap_or("")
    }

    /// Go `skipSpace`.
    fn skip_space(&mut self) {
        while matches!(
            self.byte_at(self.pos),
            Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        ) {
            self.pos += 1;
        }
    }

    /// Go `take`: consumes one of `chars` (skipping spaces first), 0 when
    /// nothing matches.
    fn take(&mut self, chars: &[u8]) -> u8 {
        self.skip_space();
        if let Some(b) = self.byte_at(self.pos).filter(|b| chars.contains(b)) {
            self.pos += 1;
            return b;
        }
        0
    }

    /// Go `sum`: left-associative `+ -` over products.
    fn sum(&mut self, ctx: &Context) -> Result<Rat, EvalError> {
        let mut left = self.product(ctx)?;
        loop {
            let op = self.take(b"+-");
            if op == 0 {
                return Ok(left);
            }
            let right = self.product(ctx)?;
            left = if op == b'+' {
                left.add(&right)
            } else {
                left.sub(&right)
            };
            check_size(&left)?;
        }
    }

    /// Go `product`: left-associative `* / %` over unary terms.
    fn product(&mut self, ctx: &Context) -> Result<Rat, EvalError> {
        let mut left = self.unary(ctx)?;
        loop {
            let op = self.take(b"*/%");
            if op == 0 {
                return Ok(left);
            }
            let right = self.unary(ctx)?;
            match op {
                b'*' => left = left.mul(&right),
                b'/' => {
                    if right.is_zero() {
                        return Err(EvalError::msg("division by zero"));
                    }
                    left = left.quo(&right);
                }
                b'%' => {
                    if !left.is_int() || !right.is_int() {
                        return Err(EvalError::msg(
                            "remainder requires integer operands; for percentages use / 100",
                        ));
                    }
                    if right.is_zero() {
                        return Err(EvalError::msg("remainder by zero"));
                    }
                    // Go `left.SetInt(new(big.Int).Rem(left.Num(), right.Num()))`:
                    // truncated remainder of the integer numerators.
                    left = Rat::from_integer(left.numerator() % right.numerator());
                }
                _ => unreachable!("take only yields * / %"),
            }
            check_size(&left)?;
        }
    }

    /// Go `unary`: cancellation guard, depth guard, leading signs, then
    /// right-associative `^`.
    fn unary(&mut self, ctx: &Context) -> Result<Rat, EvalError> {
        if ctx.is_cancelled() {
            return Err(EvalError::Cancelled);
        }
        self.depth += 1;
        // Go `defer p.depth--`: the decrement runs on every path, errors
        // included.
        let out = self.unary_body(ctx);
        self.depth -= 1;
        out
    }

    fn unary_body(&mut self, ctx: &Context) -> Result<Rat, EvalError> {
        if self.depth > MAX_DEPTH {
            return Err(EvalError::msg(format!(
                "expression nesting exceeds {} levels",
                MAX_DEPTH
            )));
        }
        let op = self.take(b"+-");
        if op != 0 {
            let mut value = self.unary(ctx)?;
            if op == b'-' {
                value = value.neg();
            }
            return Ok(value);
        }

        let left = self.primary(ctx)?;
        if self.take(b"^") == 0 {
            return Ok(left);
        }
        // Parsing the exponent as unary makes powers right-associative and
        // accepts 2^-3.
        let right = self.unary(ctx)?;
        power(&left, &right)
    }

    /// Go `primary`: parenthesized group or number.
    fn primary(&mut self, ctx: &Context) -> Result<Rat, EvalError> {
        if self.take(b"(") != 0 {
            let value = self.sum(ctx)?;
            if self.take(b")") == 0 {
                return Err(EvalError::msg(format!(
                    "expected ')' at position {}",
                    self.pos + 1
                )));
            }
            return Ok(value);
        }
        self.number()
    }

    /// Go `number`: decimal scan, optional exponent (validated before the
    /// value is parsed, like Go's Atoi-then-SetString order), then
    /// `big.Rat.SetString` over the *full* scanned token (Go slices
    /// `input[start:p.pos]` after the exponent scan).
    fn number(&mut self) -> Result<Rat, EvalError> {
        self.skip_space();
        let start = self.pos;
        self.digits();
        if self.byte_at(self.pos) == Some(b'.') {
            self.pos += 1;
            self.digits();
        }
        if self.pos == start || self.slice(start, self.pos) == "." {
            return Err(EvalError::msg(format!(
                "expected a number at position {}",
                start + 1
            )));
        }
        if matches!(self.byte_at(self.pos), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            let exponent_start = self.pos;
            if matches!(self.byte_at(self.pos), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            self.digits();
            // Go `strconv.Atoi` + range check; both failures produce this
            // message.
            let exp_str = self.slice(exponent_start, self.pos);
            match exp_str.parse::<i64>() {
                Ok(exp) if (-MAX_EXPONENT..=MAX_EXPONENT).contains(&exp) => {}
                _ => {
                    return Err(EvalError::msg(format!(
                        "scientific exponent must be an integer between -{} and {}",
                        MAX_EXPONENT, MAX_EXPONENT
                    )));
                }
            }
        }

        let token = self.slice(start, self.pos).to_string();
        let value = parse_decimal(&token)
            .ok_or_else(|| EvalError::msg(format!("invalid number at position {}", start + 1)))?;
        check_size(&value)?;
        Ok(value)
    }

    /// Go `digits`.
    fn digits(&mut self) {
        while matches!(self.byte_at(self.pos), Some(b) if b.is_ascii_digit()) {
            self.pos += 1;
        }
    }
}
