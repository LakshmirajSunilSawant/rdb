//! Expression binding (names -> row slots) and evaluation (three-valued logic, SQLite semantics).

use crate::ast::*;
use crate::error::{Error, Result};
use crate::value::*;
use std::borrow::Cow;
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub struct ColRef {
    pub table: String, // alias (or table name) the column belongs to
    pub name: String,
    pub hidden: bool,
}

/// Replace column references by `Slot`s against `schema`.
pub fn bind(e: &Expr, schema: &[ColRef]) -> Result<Expr> {
    let mut err: Option<Error> = None;
    let out = e.map(&mut |x| match x {
        Expr::Column { table, name } => {
            let mut found: Option<usize> = None;
            let mut dup = false;
            for (i, c) in schema.iter().enumerate() {
                let tmatch = table.as_ref().map_or(true, |t| c.table.eq_ignore_ascii_case(t));
                if tmatch && c.name.eq_ignore_ascii_case(&name) {
                    if found.is_some() {
                        dup = true;
                    }
                    found = Some(i);
                }
            }
            let full = match &table {
                Some(t) => format!("{t}.{name}"),
                None => name.clone(),
            };
            if dup && err.is_none() {
                err = Some(Error::Sql(format!("ambiguous column name: {full}")));
            }
            match found {
                Some(i) => Expr::Slot(i),
                None => {
                    if err.is_none() {
                        err = Some(Error::Sql(format!("no such column: {full}")));
                    }
                    Expr::Lit(Value::Null)
                }
            }
        }
        other => other,
    });
    match err {
        Some(e) => Err(e),
        None => Ok(out),
    }
}

/// True if the expression references no row data (literals/params/functions of those).
pub fn is_constant(e: &Expr) -> bool {
    let mut c = true;
    e.walk(&mut |x| {
        if matches!(x, Expr::Column { .. } | Expr::Slot(_)) || x.is_aggregate_call() {
            c = false;
        }
    });
    c
}

fn tv(b: Option<bool>) -> Value {
    match b {
        Some(x) => Value::Int(x as i64),
        None => Value::Null,
    }
}

fn cmp_op(op: BinOp, a: &Value, b: &Value) -> Value {
    match a.sql_cmp(b) {
        None => Value::Null,
        Some(o) => Value::from_bool(match op {
            BinOp::Eq => o == Ordering::Equal,
            BinOp::Ne => o != Ordering::Equal,
            BinOp::Lt => o == Ordering::Less,
            BinOp::Le => o != Ordering::Greater,
            BinOp::Gt => o == Ordering::Greater,
            BinOp::Ge => o != Ordering::Less,
            _ => unreachable!(),
        }),
    }
}

/// Evaluate without cloning when the result already exists in the row, literal or parameters.
pub fn eval_ref<'a>(e: &'a Expr, row: &'a [Value], params: &'a [Value]) -> Result<Cow<'a, Value>> {
    match e {
        Expr::Slot(i) => row.get(*i).map(Cow::Borrowed).ok_or_else(|| Error::Invalid(format!("slot {i} out of range"))),
        Expr::Lit(v) => Ok(Cow::Borrowed(v)),
        Expr::Param(i) => params.get(*i).map(Cow::Borrowed).ok_or_else(|| Error::Sql(format!("missing value for parameter {}", i + 1))),
        _ => Ok(Cow::Owned(eval(e, row, params)?)),
    }
}

pub fn eval(e: &Expr, row: &[Value], params: &[Value]) -> Result<Value> {
    Ok(match e {
        Expr::Lit(v) => v.clone(),
        Expr::Param(i) => params.get(*i).cloned().ok_or_else(|| Error::Sql(format!("missing value for parameter {}", i + 1)))?,
        Expr::Slot(i) => row.get(*i).cloned().ok_or_else(|| Error::Invalid(format!("slot {i} out of range")))?,
        Expr::Column { name, .. } => return Err(Error::Sql(format!("unbound column {name}"))),
        Expr::Window(_) => return Err(Error::Sql("misuse of window function: allowed only in the SELECT list and ORDER BY".into())),
        Expr::SubCorr { .. } => return Err(Error::Invalid("correlated subquery was not bound to a runner".into())),
        Expr::CorrRun { run, outer, lhs, negated, .. } => {
            let mut vals = Vec::with_capacity(outer.len());
            for o in outer {
                vals.push(eval(o, row, params)?);
            }
            match (run.0)(&vals)? {
                CorrResult::Scalar(v) => v,
                CorrResult::Exists(b) => Value::Int(b as i64),
                CorrResult::List(list) => {
                    let lhs = lhs.as_ref().ok_or_else(|| Error::Invalid("correlated IN without a left side".into()))?;
                    let e = Expr::InList { expr: lhs.clone(), list: list.into_iter().map(Expr::Lit).collect(), negated: *negated };
                    eval(&e, row, params)?
                }
            }
        }
        Expr::Unary(op, x) => {
            let v = eval(x, row, params)?;
            match op {
                UnOp::Neg => match v {
                    Value::Null => Value::Null,
                    Value::Int(i) => i.checked_neg().map(Value::Int).unwrap_or(Value::Real(-(i as f64))),
                    Value::Real(r) => Value::Real(-r),
                    other => arith('-', &Value::Int(0), &other),
                },
                UnOp::Plus => v,
                UnOp::Not => tv(v.truth().map(|b| !b)),
            }
        }
        Expr::Binary(op, l, r) => match op {
            BinOp::And => {
                let a = eval(l, row, params)?.truth();
                if a == Some(false) {
                    return Ok(Value::Int(0));
                }
                let b = eval(r, row, params)?.truth();
                match (a, b) {
                    (_, Some(false)) => Value::Int(0),
                    (Some(true), Some(true)) => Value::Int(1),
                    _ => Value::Null,
                }
            }
            BinOp::Or => {
                let a = eval(l, row, params)?.truth();
                if a == Some(true) {
                    return Ok(Value::Int(1));
                }
                let b = eval(r, row, params)?.truth();
                match (a, b) {
                    (_, Some(true)) => Value::Int(1),
                    (Some(false), Some(false)) => Value::Int(0),
                    _ => Value::Null,
                }
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let a = eval_ref(l, row, params)?;
                let b = eval_ref(r, row, params)?;
                cmp_op(*op, &a, &b)
            }
            BinOp::Concat => {
                let a = eval(l, row, params)?;
                let b = eval(r, row, params)?;
                match (a.to_text(), b.to_text()) {
                    (Some(x), Some(y)) => Value::Text(x + &y),
                    _ => Value::Null,
                }
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                let a = eval(l, row, params)?;
                let b = eval(r, row, params)?;
                let c = match op {
                    BinOp::Add => '+',
                    BinOp::Sub => '-',
                    BinOp::Mul => '*',
                    BinOp::Div => '/',
                    _ => '%',
                };
                arith(c, &a, &b)
            }
        },
        Expr::IsNull { expr, negated } => {
            let n = eval_ref(expr, row, params)?.is_null();
            Value::from_bool(n != *negated)
        }
        Expr::Like { expr, pattern, negated } => {
            let v = eval_ref(expr, row, params)?;
            let p = eval_ref(pattern, row, params)?;
            match (&*v, &*p) {
                (Value::Text(t), Value::Text(p)) => Value::from_bool(like_match(t, p) != *negated),
                (a, b) => match (a.to_text(), b.to_text()) {
                    (Some(t), Some(p)) => Value::from_bool(like_match(&t, &p) != *negated),
                    _ => Value::Null,
                },
            }
        }
        Expr::InList { expr, list, negated } => {
            let v = eval_ref(expr, row, params)?;
            if list.is_empty() {
                // x IN () is false and x NOT IN () is true, even for a NULL x
                return Ok(Value::from_bool(*negated));
            }
            if v.is_null() {
                return Ok(Value::Null);
            }
            let mut saw_null = false;
            for item in list {
                let x = eval_ref(item, row, params)?;
                match v.sql_cmp(&x) {
                    Some(Ordering::Equal) => return Ok(Value::from_bool(!*negated)),
                    None => saw_null = true,
                    _ => {}
                }
            }
            if saw_null {
                Value::Null
            } else {
                Value::from_bool(*negated)
            }
        }
        Expr::Between { expr, lo, hi, negated } => {
            let v = eval_ref(expr, row, params)?;
            let l = eval_ref(lo, row, params)?;
            let h = eval_ref(hi, row, params)?;
            let ge = v.sql_cmp(&l).map(|o| o != Ordering::Less);
            let le = v.sql_cmp(&h).map(|o| o != Ordering::Greater);
            let both = match (ge, le) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            tv(both.map(|b| b != *negated))
        }
        Expr::Cast { expr, ty } => cast_value(eval(expr, row, params)?, *ty),
        Expr::Subquery(_) | Expr::Exists(_) | Expr::InSelect { .. } | Expr::SubScalar(_) | Expr::SubExists(_) | Expr::SubIn { .. } => {
            return Err(Error::Sql("subquery was not resolved before evaluation".into()));
        }
        Expr::Case { whens, else_ } => {
            for (c, r) in whens {
                if eval(c, row, params)?.truth() == Some(true) {
                    return eval(r, row, params);
                }
            }
            match else_ {
                Some(e) => eval(e, row, params)?,
                None => Value::Null,
            }
        }
        Expr::Func { name, args, .. } => {
            if e.is_aggregate_call() {
                return Err(Error::Sql(format!("misuse of aggregate function {name}()")));
            }
            eval_func(name, args, row, params)?
        }
    })
}

fn eval_func(name: &str, args: &[Expr], row: &[Value], params: &[Value]) -> Result<Value> {
    let argc = |n: usize| -> Result<()> {
        if args.len() != n {
            Err(Error::Sql(format!("wrong number of arguments to function {name}()")))
        } else {
            Ok(())
        }
    };
    let ev = |i: usize| eval(&args[i], row, params);
    Ok(match name {
        "coalesce" => {
            if args.len() < 2 {
                return Err(Error::Sql("wrong number of arguments to function coalesce()".into()));
            }
            for i in 0..args.len() {
                let v = ev(i)?;
                if !v.is_null() {
                    return Ok(v);
                }
            }
            Value::Null
        }
        "ifnull" => {
            argc(2)?;
            let a = ev(0)?;
            if a.is_null() {
                ev(1)?
            } else {
                a
            }
        }
        "nullif" => {
            argc(2)?;
            let (a, b) = (ev(0)?, ev(1)?);
            if a.sql_cmp(&b) == Some(Ordering::Equal) {
                Value::Null
            } else {
                a
            }
        }
        "abs" => {
            argc(1)?;
            match ev(0)? {
                Value::Null => Value::Null,
                Value::Int(i) => i.checked_abs().map(Value::Int).unwrap_or(Value::Real((i as f64).abs())),
                Value::Real(r) => Value::Real(r.abs()),
                other => match parse_numeric_prefix(&other.to_text().unwrap_or_default()) {
                    Value::Int(i) => Value::Real((i as f64).abs()),
                    Value::Real(r) => Value::Real(r.abs()),
                    _ => Value::Real(0.0),
                },
            }
        }
        "length" => {
            argc(1)?;
            match ev(0)? {
                Value::Null => Value::Null,
                Value::Blob(b) => Value::Int(b.len() as i64),
                v => Value::Int(v.to_text().unwrap().chars().count() as i64),
            }
        }
        "upper" | "lower" => {
            argc(1)?;
            match ev(0)?.to_text() {
                None => Value::Null,
                Some(s) => Value::Text(if name == "upper" { s.to_ascii_uppercase() } else { s.to_ascii_lowercase() }),
            }
        }
        "typeof" => {
            argc(1)?;
            Value::Text(
                match ev(0)? {
                    Value::Null => "null",
                    Value::Int(_) => "integer",
                    Value::Real(_) => "real",
                    Value::Text(_) => "text",
                    Value::Blob(_) => "blob",
                }
                .into(),
            )
        }
        "round" => {
            if args.is_empty() || args.len() > 2 {
                return Err(Error::Sql("wrong number of arguments to function round()".into()));
            }
            let v = ev(0)?;
            let d = if args.len() == 2 { ev(1)? } else { Value::Int(0) };
            match (v.as_f64(), d.as_f64()) {
                (Some(x), Some(d)) => {
                    let m = 10f64.powi((d as i32).clamp(0, 30));
                    Value::Real((x * m).round() / m)
                }
                _ => Value::Null,
            }
        }
        "substr" | "substring" => {
            if args.len() < 2 || args.len() > 3 {
                return Err(Error::Sql("wrong number of arguments to function substr()".into()));
            }
            let s = ev(0)?;
            let y = ev(1)?;
            let z = if args.len() == 3 { Some(ev(2)?) } else { None };
            let Some(text) = s.to_text() else { return Ok(Value::Null) };
            let Value::Int(mut p1) = (match y {
                Value::Null => return Ok(Value::Null),
                v => Value::Int(v.as_f64().unwrap_or(0.0) as i64),
            }) else {
                unreachable!()
            };
            let mut p2: i64 = match z {
                None => i64::MAX / 4,
                Some(Value::Null) => return Ok(Value::Null),
                Some(v) => v.as_f64().unwrap_or(0.0) as i64,
            };
            let chars: Vec<char> = text.chars().collect();
            let len = chars.len() as i64;
            if p1 < 0 {
                p1 += len;
                if p1 < 0 {
                    p2 += p1;
                    p1 = 0;
                }
            } else if p1 > 0 {
                p1 -= 1;
            } else if p2 > 0 {
                p2 -= 1;
            }
            if p2 < 0 {
                p1 += p2;
                p2 = -p2;
                if p1 < 0 {
                    p2 += p1;
                    p1 = 0;
                }
            }
            let start = p1.clamp(0, len) as usize;
            let end = (p1 + p2).clamp(0, len) as usize;
            Value::Text(chars[start..end.max(start)].iter().collect())
        }
        "replace" => {
            argc(3)?;
            let (a, b, c) = (ev(0)?, ev(1)?, ev(2)?);
            match (a.to_text(), b.to_text(), c.to_text()) {
                (Some(x), Some(y), Some(z)) => Value::Text(if y.is_empty() { x } else { x.replace(&y, &z) }),
                _ => Value::Null,
            }
        }
        "trim" | "ltrim" | "rtrim" => {
            if args.is_empty() || args.len() > 2 {
                return Err(Error::Sql(format!("wrong number of arguments to function {name}()")));
            }
            let x = ev(0)?;
            let chars = if args.len() == 2 { ev(1)?.to_text() } else { Some(" ".to_string()) };
            match (x.to_text(), chars) {
                (Some(x), Some(cs)) => {
                    let set: Vec<char> = cs.chars().collect();
                    let f = |c: char| set.contains(&c);
                    Value::Text(
                        match name {
                            "trim" => x.trim_matches(f),
                            "ltrim" => x.trim_start_matches(f),
                            _ => x.trim_end_matches(f),
                        }
                        .to_string(),
                    )
                }
                _ => Value::Null,
            }
        }
        "instr" => {
            argc(2)?;
            match (ev(0)?.to_text(), ev(1)?.to_text()) {
                (Some(x), Some(y)) => Value::Int(match x.find(&y) {
                    Some(byte) => x[..byte].chars().count() as i64 + 1,
                    None => 0,
                }),
                _ => Value::Null,
            }
        }
        "min" | "max" if args.len() >= 2 => {
            let mut best: Option<Value> = None;
            for i in 0..args.len() {
                let v = ev(i)?;
                if v.is_null() {
                    return Ok(Value::Null);
                }
                best = Some(match best {
                    None => v,
                    Some(b) => {
                        let o = v.total_cmp(&b);
                        if (name == "min" && o == Ordering::Less) || (name == "max" && o == Ordering::Greater) {
                            v
                        } else {
                            b
                        }
                    }
                });
            }
            best.unwrap()
        }
        _ => return Err(Error::Sql(format!("no such function: {name}"))),
    })
}

fn int_prefix(s: &str) -> i64 {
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
    if i == ds {
        return 0;
    }
    match t[..i].parse::<i64>() {
        Ok(v) => v,
        Err(_) => {
            if b[0] == b'-' {
                i64::MIN
            } else {
                i64::MAX
            }
        }
    }
}

/// SQLite CAST semantics (BOOLEAN casts like INTEGER).
pub fn cast_value(v: Value, ty: ColType) -> Value {
    if v.is_null() {
        return Value::Null;
    }
    match ty {
        ColType::Integer | ColType::Boolean => match v {
            Value::Int(_) => v,
            Value::Real(r) => Value::Int(if r.is_nan() { 0 } else { r.trunc().clamp(i64::MIN as f64, i64::MAX as f64) as i64 }),
            Value::Text(s) => Value::Int(int_prefix(&s)),
            Value::Blob(b) => Value::Int(int_prefix(&String::from_utf8_lossy(&b))),
            Value::Null => Value::Null,
        },
        ColType::Real => match v {
            Value::Real(_) => v,
            Value::Int(i) => Value::Real(i as f64),
            Value::Text(s) => Value::Real(parse_numeric_prefix(&s).as_f64().unwrap_or(0.0)),
            Value::Blob(b) => Value::Real(parse_numeric_prefix(&String::from_utf8_lossy(&b)).as_f64().unwrap_or(0.0)),
            Value::Null => Value::Null,
        },
        ColType::Text => Value::Text(v.to_text().unwrap_or_default()),
        ColType::Blob => match v {
            Value::Blob(_) => v,
            other => Value::Blob(other.to_text().unwrap_or_default().into_bytes()),
        },
    }
}

/// Evaluate a constant expression (no row).
pub fn eval_const(e: &Expr, params: &[Value]) -> Result<Value> {
    eval(e, &[], params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_one;

    fn ev(sql_expr: &str) -> Value {
        let stmt = parse_one(&format!("SELECT {sql_expr}")).unwrap();
        let Stmt::Select(s) = stmt else { panic!() };
        let SelectItem::Expr(e, _) = &s.items[0] else { panic!() };
        eval(e, &[], &[]).unwrap()
    }

    #[test]
    fn three_valued_logic() {
        assert_eq!(ev("NULL AND 0"), Value::Int(0));
        assert!(ev("NULL AND 1").is_null());
        assert_eq!(ev("NULL OR 1"), Value::Int(1));
        assert!(ev("NULL OR 0").is_null());
        assert!(ev("NOT NULL").is_null());
        assert!(ev("NULL = NULL").is_null());
        assert_eq!(ev("NULL IS NULL"), Value::Int(1));
        assert_eq!(ev("1 IN (2, 1)"), Value::Int(1));
        assert!(ev("1 IN (2, NULL)").is_null());
        assert_eq!(ev("1 NOT IN (2, 3)"), Value::Int(1));
        assert!(ev("NULL IN (1)").is_null());
        assert_eq!(ev("5 BETWEEN 1 AND 10"), Value::Int(1));
        assert_eq!(ev("5 NOT BETWEEN 1 AND 4"), Value::Int(1));
    }

    #[test]
    fn arithmetic_and_strings() {
        assert_eq!(ev("7 / 2"), Value::Int(3));
        assert_eq!(ev("7 / 2.0"), Value::Real(3.5));
        assert!(ev("1 / 0").is_null());
        assert_eq!(ev("'a' || 'b' || 1"), Value::Text("ab1".into()));
        assert!(ev("'a' || NULL").is_null());
        assert_eq!(ev("2 + 3 * 4"), Value::Int(14));
        assert_eq!(ev("-(-3)"), Value::Int(3));
        assert_eq!(ev("'Hello' LIKE 'h%'"), Value::Int(1));
        assert_eq!(ev("CASE WHEN 1 > 2 THEN 'a' WHEN 2 > 1 THEN 'b' ELSE 'c' END"), Value::Text("b".into()));
        assert_eq!(ev("1 < 2.5"), Value::Int(1));
        assert_eq!(ev("'a' < 'b'"), Value::Int(1));
    }

    #[test]
    fn functions() {
        assert_eq!(ev("coalesce(NULL, NULL, 3)"), Value::Int(3));
        assert_eq!(ev("abs(-4)"), Value::Int(4));
        assert_eq!(ev("length('héllo')"), Value::Int(5));
        assert_eq!(ev("upper('abc')"), Value::Text("ABC".into()));
        assert_eq!(ev("substr('hello', 2, 3)"), Value::Text("ell".into()));
        assert_eq!(ev("substr('hello', -3)"), Value::Text("llo".into()));
        assert_eq!(ev("substr('hello', 0, 2)"), Value::Text("h".into()));
        assert_eq!(ev("substr('hello', 10)"), Value::Text("".into()));
        assert_eq!(ev("nullif(1, 1)"), Value::Null);
        assert_eq!(ev("max(1, 5, 3)"), Value::Int(5));
        assert_eq!(ev("round(2.567, 2)"), Value::Real(2.57));
        assert_eq!(ev("typeof(1.5)"), Value::Text("real".into()));
    }

    #[test]
    fn binding() {
        let schema = vec![
            ColRef { table: "a".into(), name: "x".into(), hidden: false },
            ColRef { table: "b".into(), name: "x".into(), hidden: false },
            ColRef { table: "b".into(), name: "y".into(), hidden: false },
        ];
        let col = |t: Option<&str>, n: &str| Expr::Column { table: t.map(String::from), name: n.into() };
        assert!(matches!(bind(&col(Some("b"), "x"), &schema).unwrap(), Expr::Slot(1)));
        assert!(matches!(bind(&col(None, "Y"), &schema).unwrap(), Expr::Slot(2)));
        assert!(bind(&col(None, "x"), &schema).is_err()); // ambiguous
        assert!(bind(&col(None, "zzz"), &schema).is_err());
    }
}
