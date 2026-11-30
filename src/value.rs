//! SQL values, comparison, arithmetic, memcomparable key encoding, row codec.

use crate::error::{Error, Result};
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColType {
    Integer,
    Real,
    Text,
    Blob,
    Boolean,
}

impl ColType {
    pub fn name(self) -> &'static str {
        match self {
            ColType::Integer => "INTEGER",
            ColType::Real => "REAL",
            ColType::Text => "TEXT",
            ColType::Blob => "BLOB",
            ColType::Boolean => "BOOLEAN",
        }
    }
    pub fn to_u8(self) -> u8 {
        match self {
            ColType::Integer => 0,
            ColType::Real => 1,
            ColType::Text => 2,
            ColType::Blob => 3,
            ColType::Boolean => 4,
        }
    }
    pub fn from_u8(b: u8) -> Option<ColType> {
        Some(match b {
            0 => ColType::Integer,
            1 => ColType::Real,
            2 => ColType::Text,
            3 => ColType::Blob,
            4 => ColType::Boolean,
            _ => return None,
        })
    }
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    fn rank(&self) -> u8 {
        match self {
            Value::Null => 0,
            Value::Int(_) | Value::Real(_) => 1,
            Value::Text(_) => 2,
            Value::Blob(_) => 3,
        }
    }

    /// Total order used for ORDER BY, GROUP BY, indexes: NULL < numbers < text < blob.
    pub fn total_cmp(&self, other: &Value) -> Ordering {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a.cmp(b),
            (Value::Int(a), Value::Real(b)) => cmp_int_real(*a, *b),
            (Value::Real(a), Value::Int(b)) => cmp_int_real(*b, *a).reverse(),
            (Value::Real(a), Value::Real(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Value::Text(a), Value::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Value::Blob(a), Value::Blob(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }

    /// SQL comparison: None when either side is NULL.
    pub fn sql_cmp(&self, other: &Value) -> Option<Ordering> {
        if self.is_null() || other.is_null() {
            None
        } else {
            Some(self.total_cmp(other))
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Real(r) => Some(*r),
            _ => None,
        }
    }

    /// SQLite-style truthiness: NULL -> None.
    pub fn truth(&self) -> Option<bool> {
        match self {
            Value::Null => None,
            Value::Int(i) => Some(*i != 0),
            Value::Real(r) => Some(*r != 0.0),
            Value::Text(s) => Some(parse_numeric_prefix(s).as_f64().unwrap_or(0.0) != 0.0),
            Value::Blob(_) => Some(false),
        }
    }

    pub fn from_bool(b: bool) -> Value {
        Value::Int(b as i64)
    }

    /// Check/convert for storing into a column of type `ty`.
    pub fn coerce_for_column(&self, ty: ColType, col: &str) -> Result<Value> {
        let bad = || Error::Constraint(format!("type mismatch: cannot store {} in {} column '{col}'", self.type_name(), ty.name()));
        Ok(match (self, ty) {
            (Value::Null, _) => Value::Null,
            (Value::Int(_), ColType::Integer) => self.clone(),
            (Value::Int(i), ColType::Real) => Value::Real(*i as f64),
            (Value::Real(_), ColType::Real) => self.clone(),
            (Value::Real(r), ColType::Integer) if r.fract() == 0.0 && r.abs() < 9.0e18 => Value::Int(*r as i64),
            (Value::Text(_), ColType::Text) => self.clone(),
            (Value::Blob(_), ColType::Blob) => self.clone(),
            (Value::Int(i), ColType::Boolean) if *i == 0 || *i == 1 => self.clone(),
            _ => return Err(bad()),
        })
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "NULL",
            Value::Int(_) => "INTEGER",
            Value::Real(_) => "REAL",
            Value::Text(_) => "TEXT",
            Value::Blob(_) => "BLOB",
        }
    }

    /// Text form used by `||`, CAST-less coercions and the shell.
    pub fn to_text(&self) -> Option<String> {
        match self {
            Value::Null => None,
            Value::Int(i) => Some(i.to_string()),
            Value::Real(r) => Some(fmt_real(*r)),
            Value::Text(s) => Some(s.clone()),
            Value::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
        }
    }

    /// Canonical single-line rendering (matches the differential test harness).
    pub fn render(&self) -> String {
        match self {
            Value::Null => "NULL".to_string(),
            Value::Int(i) => i.to_string(),
            Value::Real(r) => fmt_real(*r),
            Value::Text(s) => s.clone(),
            Value::Blob(b) => {
                let mut s = String::from("x'");
                for x in b {
                    s.push_str(&format!("{x:02x}"));
                }
                s.push('\'');
                s
            }
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        self.total_cmp(other) == Ordering::Equal
    }
}

fn cmp_int_real(i: i64, r: f64) -> Ordering {
    if r.is_nan() {
        return Ordering::Greater;
    }
    if r >= 9.223372036854775807e18 {
        return Ordering::Less;
    }
    if r < -9.223372036854775808e18 {
        return Ordering::Greater;
    }
    let ri = r.floor();
    match i.cmp(&(ri as i64)) {
        Ordering::Equal => {
            if r > ri {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        }
        o => o,
    }
}

pub fn fmt_real(r: f64) -> String {
    if r.is_nan() {
        return "NaN".into();
    }
    if r.is_infinite() {
        return if r > 0.0 { "Inf".into() } else { "-Inf".into() };
    }
    if r == r.trunc() && r.abs() < 1e15 {
        return format!("{:.1}", r);
    }
    // SQLite prints reals with 15 significant digits ("%!.15g"): 0.1 + 0.2 shows as 0.3
    let e = format!("{:.14e}", r.abs());
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let sign = if r < 0.0 { "-" } else { "" };
    let trim = |s: &str| s.trim_end_matches('0').to_string();
    if exp < -4 || exp >= 15 {
        let rest = trim(&digits[1..]);
        let rest = if rest.is_empty() { "0".to_string() } else { rest };
        format!("{sign}{}.{rest}e{}{:02}", &digits[..1], if exp < 0 { '-' } else { '+' }, exp.abs())
    } else if exp >= 0 {
        let (int, frac) = digits.split_at(exp as usize + 1);
        let frac = trim(frac);
        format!("{sign}{int}.{}", if frac.is_empty() { "0" } else { &frac })
    } else {
        format!("{sign}0.{}{}", "0".repeat((-exp - 1) as usize), trim(&digits))
    }
}

/// SQLite-like: parse the longest numeric prefix of a string, else 0.
pub fn parse_numeric_prefix(s: &str) -> Value {
    let t = s.trim_start();
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut is_real = false;
    if i < b.len() && b[i] == b'.' {
        let save = i;
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == fs && save == ds {
            i = save;
        } else {
            is_real = true;
        }
    }
    if i == ds {
        return Value::Int(0);
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let es = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > es {
            i = j;
            is_real = true;
        }
    }
    let num = &t[..i];
    if !is_real {
        if let Ok(v) = num.parse::<i64>() {
            return Value::Int(v);
        }
    }
    Value::Real(num.parse::<f64>().unwrap_or(0.0))
}

fn num_of(v: &Value) -> Value {
    match v {
        Value::Text(s) => parse_numeric_prefix(s),
        Value::Blob(_) => Value::Int(0),
        other => other.clone(),
    }
}

pub fn arith(op: char, a: &Value, b: &Value) -> Value {
    if a.is_null() || b.is_null() {
        return Value::Null;
    }
    let (a, b) = (num_of(a), num_of(b));
    match (&a, &b) {
        (Value::Int(x), Value::Int(y)) => match op {
            '+' => x.checked_add(*y).map(Value::Int).unwrap_or(Value::Real(*x as f64 + *y as f64)),
            '-' => x.checked_sub(*y).map(Value::Int).unwrap_or(Value::Real(*x as f64 - *y as f64)),
            '*' => x.checked_mul(*y).map(Value::Int).unwrap_or(Value::Real(*x as f64 * *y as f64)),
            '/' => {
                if *y == 0 {
                    Value::Null
                } else {
                    x.checked_div(*y).map(Value::Int).unwrap_or(Value::Real(*x as f64 / *y as f64))
                }
            }
            '%' => {
                if *y == 0 {
                    Value::Null
                } else {
                    Value::Int(x.checked_rem(*y).unwrap_or(0))
                }
            }
            _ => Value::Null,
        },
        _ => {
            let (x, y) = (a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0));
            match op {
                '+' => Value::Real(x + y),
                '-' => Value::Real(x - y),
                '*' => Value::Real(x * y),
                '/' => {
                    if y == 0.0 {
                        Value::Null
                    } else {
                        Value::Real(x / y)
                    }
                }
                '%' => {
                    let (xi, yi) = (x as i64, y as i64);
                    if yi == 0 {
                        Value::Null
                    } else {
                        Value::Real((xi.checked_rem(yi).unwrap_or(0)) as f64)
                    }
                }
                _ => Value::Null,
            }
        }
    }
}

/// SQL LIKE: `%` any run, `_` any char, ASCII case-insensitive.
pub fn like_match(text: &str, pat: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pat.chars().collect();
    fn go(t: &[char], p: &[char]) -> bool {
        let (mut ti, mut pi) = (0usize, 0usize);
        let (mut star, mut mark) = (usize::MAX, 0usize);
        while ti < t.len() {
            if pi < p.len() && (p[pi] == '_' || p[pi].eq_ignore_ascii_case(&t[ti])) && p[pi] != '%' {
                ti += 1;
                pi += 1;
            } else if pi < p.len() && p[pi] == '%' {
                star = pi;
                mark = ti;
                pi += 1;
            } else if star != usize::MAX {
                pi = star + 1;
                mark += 1;
                ti = mark;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == '%' {
            pi += 1;
        }
        pi == p.len()
    }
    go(&t, &p)
}

// ---------------------------------------------------------------- memcomparable keys

const T_NULL: u8 = 0x00;
const T_INT: u8 = 0x10;
const T_REAL: u8 = 0x20;
const T_TEXT: u8 = 0x30;
const T_BLOB: u8 = 0x40;

fn push_escaped(out: &mut Vec<u8>, bytes: &[u8]) {
    for &b in bytes {
        out.push(b);
        if b == 0 {
            out.push(0xFF);
        }
    }
    out.push(0);
    out.push(1);
}

/// Append the order-preserving encoding of `v`.
pub fn encode_key_value(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => out.push(T_NULL),
        Value::Int(i) => {
            out.push(T_INT);
            out.extend_from_slice(&((*i as u64) ^ 0x8000_0000_0000_0000).to_be_bytes());
        }
        Value::Real(r) => {
            out.push(T_REAL);
            let bits = if *r == 0.0 { 0u64 } else { r.to_bits() }; // -0.0 == 0.0
            let enc = if bits >> 63 == 1 { !bits } else { bits | 0x8000_0000_0000_0000 };
            out.extend_from_slice(&enc.to_be_bytes());
        }
        Value::Text(s) => {
            out.push(T_TEXT);
            push_escaped(out, s.as_bytes());
        }
        Value::Blob(b) => {
            out.push(T_BLOB);
            push_escaped(out, b);
        }
    }
}

/// Key bytes where numerically equal values are byte-equal (1 and 1.0, 0.0 and -0.0), as DISTINCT,
/// GROUP BY and hash joins require. Not order-preserving across the int/real boundary; use
/// `encode_key_value` for index keys.
pub fn encode_key_value_norm(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Int(i) if i.unsigned_abs() < (1u64 << 53) => encode_key_value(out, &Value::Real(*i as f64)),
        other => encode_key_value(out, other),
    }
}

pub fn encode_key(vals: &[Value]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 9);
    for v in vals {
        encode_key_value(&mut out, v);
    }
    out
}

/// Smallest byte string strictly greater than every key that has `prefix` as a prefix.
pub fn prefix_successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut v = prefix.to_vec();
    while let Some(last) = v.pop() {
        if last != 0xFF {
            v.push(last + 1);
            return Some(v);
        }
    }
    None
}

/// Decode as many memcomparable values as possible from the front of `buf`
/// (used by the debug commands); returns the values and the undecoded remainder.
pub fn decode_key_values(mut buf: &[u8]) -> (Vec<Value>, &[u8]) {
    let mut out = Vec::new();
    while let Some(&tag) = buf.first() {
        match tag {
            T_NULL => {
                out.push(Value::Null);
                buf = &buf[1..];
            }
            T_INT if buf.len() >= 9 => {
                let u = u64::from_be_bytes(buf[1..9].try_into().unwrap()) ^ 0x8000_0000_0000_0000;
                out.push(Value::Int(u as i64));
                buf = &buf[9..];
            }
            T_REAL if buf.len() >= 9 => {
                let e = u64::from_be_bytes(buf[1..9].try_into().unwrap());
                let bits = if e >> 63 == 1 { e & 0x7FFF_FFFF_FFFF_FFFF } else { !e };
                out.push(Value::Real(f64::from_bits(bits)));
                buf = &buf[9..];
            }
            T_TEXT | T_BLOB => {
                let mut bytes = Vec::new();
                let mut i = 1;
                let mut closed = false;
                while i < buf.len() {
                    if buf[i] == 0 {
                        if buf.get(i + 1) == Some(&0xFF) {
                            bytes.push(0);
                            i += 2;
                            continue;
                        }
                        if buf.get(i + 1) == Some(&1) {
                            closed = true;
                            i += 2;
                        }
                        break;
                    }
                    bytes.push(buf[i]);
                    i += 1;
                }
                if !closed {
                    break;
                }
                out.push(if tag == T_TEXT { Value::Text(String::from_utf8_lossy(&bytes).into_owned()) } else { Value::Blob(bytes) });
                buf = &buf[i..];
            }
            _ => break,
        }
    }
    (out, buf)
}

// ---------------------------------------------------------------- row codec

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut shift = 0;
    let mut v = 0u64;
    loop {
        let b = *buf.get(*pos).ok_or_else(|| Error::Corruption("truncated varint".into()))?;
        *pos += 1;
        v |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
        if shift > 63 {
            return Err(Error::Corruption("varint too long".into()));
        }
    }
}

pub fn encode_row(out: &mut Vec<u8>, row: &[Value]) {
    for v in row {
        match v {
            Value::Null => out.push(0),
            Value::Int(i) => {
                out.push(1);
                put_varint(out, ((*i << 1) ^ (*i >> 63)) as u64);
            }
            Value::Real(r) => {
                out.push(2);
                out.extend_from_slice(&r.to_le_bytes());
            }
            Value::Text(s) => {
                out.push(3);
                put_varint(out, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Value::Blob(b) => {
                out.push(4);
                put_varint(out, b.len() as u64);
                out.extend_from_slice(b);
            }
        }
    }
}

pub fn decode_row(buf: &[u8], ncols: usize) -> Result<Vec<Value>> {
    decode_row_masked(buf, ncols, None)
}

/// Decode a row, materialising only the columns flagged in `needed` (others become NULL and
/// their bytes are skipped without allocating).
pub fn decode_row_masked(buf: &[u8], ncols: usize, needed: Option<&[bool]>) -> Result<Vec<Value>> {
    let mut row = Vec::with_capacity(ncols);
    decode_row_masked_into(buf, ncols, needed, &mut row)?;
    Ok(row)
}

/// Like `decode_row_masked`, but appends the `ncols` values to `out` (nothing is appended on error).
pub fn decode_row_masked_into(buf: &[u8], ncols: usize, needed: Option<&[bool]>, out: &mut Vec<Value>) -> Result<()> {
    decode_row_with(buf, ncols, needed, out, &|_| Value::Null)
}

/// Like `decode_row_masked_into`; `missing(col)` supplies the value of a trailing column the stored
/// row predates (a column added by ALTER TABLE after the row was written).
pub fn decode_row_with(buf: &[u8], ncols: usize, needed: Option<&[bool]>, out: &mut Vec<Value>, missing: &dyn Fn(usize) -> Value) -> Result<()> {
    let start = out.len();
    let r = decode_cols(buf, ncols, needed, out, missing);
    if r.is_err() {
        out.truncate(start);
    }
    r
}

fn decode_cols(buf: &[u8], ncols: usize, needed: Option<&[bool]>, row: &mut Vec<Value>, missing: &dyn Fn(usize) -> Value) -> Result<()> {
    let mut pos = 0;
    let trunc = || Error::Corruption("truncated row".into());
    for col in 0..ncols {
        let want = needed.map_or(true, |n| n.get(col).copied().unwrap_or(true));
        if pos >= buf.len() && col > 0 {
            row.push(if want { missing(col) } else { Value::Null });
            continue;
        }
        let tag = *buf.get(pos).ok_or_else(trunc)?;
        pos += 1;
        row.push(match tag {
            0 => Value::Null,
            1 => {
                let z = get_varint(buf, &mut pos)?;
                if want {
                    Value::Int(((z >> 1) as i64) ^ -((z & 1) as i64))
                } else {
                    Value::Null
                }
            }
            2 => {
                let b = buf.get(pos..pos + 8).ok_or_else(trunc)?;
                pos += 8;
                if want {
                    Value::Real(f64::from_le_bytes(b.try_into().unwrap()))
                } else {
                    Value::Null
                }
            }
            3 | 4 => {
                let len = get_varint(buf, &mut pos)? as usize;
                let b = buf.get(pos..pos + len).ok_or_else(trunc)?;
                pos += len;
                if !want {
                    Value::Null
                } else if tag == 3 {
                    Value::Text(String::from_utf8(b.to_vec()).map_err(|_| Error::Corruption("bad utf8".into()))?)
                } else {
                    Value::Blob(b.to_vec())
                }
            }
            t => return Err(Error::Corruption(format!("bad value tag {t}"))),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<Value> {
        vec![
            Value::Null,
            Value::Int(i64::MIN),
            Value::Int(-5),
            Value::Int(0),
            Value::Int(7),
            Value::Int(i64::MAX),
            Value::Text(String::new()),
            Value::Text("a".into()),
            Value::Text("a\0b".into()),
            Value::Text("ab".into()),
            Value::Text("b".into()),
            Value::Blob(vec![]),
            Value::Blob(vec![0]),
            Value::Blob(vec![0, 1]),
            Value::Blob(vec![1]),
        ]
    }

    #[test]
    fn key_encoding_preserves_order() {
        let s = samples();
        for a in &s {
            for b in &s {
                let (ka, kb) = (encode_key(&[a.clone()]), encode_key(&[b.clone()]));
                assert_eq!(ka.cmp(&kb), a.total_cmp(b), "{a:?} vs {b:?}");
            }
        }
        let reals = [-1e300, -2.5, -0.0, 0.0, 1e-300, 0.5, 2.5, 1e300];
        for w in reals.windows(2) {
            let (a, b) = (Value::Real(w[0]), Value::Real(w[1]));
            assert!(encode_key(&[a]) <= encode_key(&[b]));
        }
    }

    #[test]
    fn composite_keys_are_prefix_free() {
        let a = encode_key(&[Value::Text("a".into()), Value::Int(9)]);
        let b = encode_key(&[Value::Text("ab".into()), Value::Int(1)]);
        assert!(a < b);
        let c = encode_key(&[Value::Text("a".into()), Value::Int(10)]);
        assert!(a < c);
    }

    #[test]
    fn key_decoding_inverts_encoding() {
        let vals = vec![Value::Null, Value::Int(-77), Value::Real(2.5), Value::Real(-0.25), Value::Text("a\0b".into()), Value::Blob(vec![0, 1, 255])];
        let enc = encode_key(&vals);
        let (back, rest) = decode_key_values(&enc);
        assert!(rest.is_empty());
        assert_eq!(back.len(), vals.len());
        for (a, b) in vals.iter().zip(back.iter()) {
            assert_eq!(a, b);
        }
    }

    #[test]
    fn row_roundtrip() {
        let row = vec![
            Value::Null,
            Value::Int(-123456789),
            Value::Int(i64::MIN),
            Value::Real(3.25),
            Value::Text("héllo".into()),
            Value::Blob(vec![0, 255, 7]),
        ];
        let mut buf = Vec::new();
        encode_row(&mut buf, &row);
        let back = decode_row(&buf, row.len()).unwrap();
        assert_eq!(row.len(), back.len());
        for (a, b) in row.iter().zip(back.iter()) {
            assert_eq!(a, b);
        }
        assert!(decode_row(&buf[..buf.len() - 1], row.len()).is_err());
    }

    #[test]
    fn like_and_arith() {
        assert!(like_match("Hello", "h%o"));
        assert!(like_match("Hello", "_ELLO"));
        assert!(!like_match("Hello", "h%x"));
        assert!(like_match("", "%"));
        assert!(like_match("abc", "%b%"));
        assert_eq!(arith('/', &Value::Int(7), &Value::Int(2)), Value::Int(3));
        assert_eq!(arith('/', &Value::Int(-7), &Value::Int(2)), Value::Int(-3));
        assert!(arith('/', &Value::Int(1), &Value::Int(0)).is_null());
        assert_eq!(arith('+', &Value::Int(1), &Value::Real(0.5)), Value::Real(1.5));
        assert!(matches!(arith('+', &Value::Int(i64::MAX), &Value::Int(1)), Value::Real(_)));
        assert_eq!(arith('+', &Value::Text("12abc".into()), &Value::Int(1)), Value::Int(13));
        assert_eq!(arith('%', &Value::Int(-7), &Value::Int(3)), Value::Int(-1));
    }

    #[test]
    fn reals_print_like_sqlite() {
        assert_eq!(fmt_real(0.1 + 0.2), "0.3");
        assert_eq!(fmt_real(3.0), "3.0");
        assert_eq!(fmt_real(-2.5), "-2.5");
        assert_eq!(fmt_real(1.0 / 3.0), "0.333333333333333");
        assert_eq!(fmt_real(100.25), "100.25");
        assert_eq!(fmt_real(1e21), "1.0e+21");
        assert_eq!(fmt_real(1.5e-7), "1.5e-07");
        assert_eq!(fmt_real(0.0001234), "0.0001234");
        assert_eq!(fmt_real(123456789012345678.0), "1.23456789012346e+17");
    }

    #[test]
    fn int_real_comparison() {
        assert_eq!(Value::Int(2).total_cmp(&Value::Real(2.0)), Ordering::Equal);
        assert_eq!(Value::Int(2).total_cmp(&Value::Real(2.5)), Ordering::Less);
        assert_eq!(Value::Real(2.5).total_cmp(&Value::Int(2)), Ordering::Greater);
        assert_eq!(Value::Null.total_cmp(&Value::Int(i64::MIN)), Ordering::Less);
        assert_eq!(Value::Int(5).total_cmp(&Value::Text("a".into())), Ordering::Less);
    }
}
