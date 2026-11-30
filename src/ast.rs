//! SQL abstract syntax tree.

use crate::error::Result;
use crate::value::{ColType, Value};
use std::sync::Arc;

/// Parameter indexes from here up stand for columns of the enclosing query in a correlated subquery.
pub const OUTER_BASE: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorrKind {
    Scalar,
    Exists,
    In,
}

/// Result of running a correlated subquery for one set of outer values.
#[derive(Clone, Debug)]
pub enum CorrResult {
    Scalar(Value),
    Exists(bool),
    List(Vec<Value>),
}

/// Runs a correlated subquery for the given outer column values (installed at run time).
#[derive(Clone)]
pub struct RunHandle(pub Arc<dyn Fn(&[Value]) -> Result<CorrResult> + Send + Sync>);

impl std::fmt::Debug for RunHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<correlated subquery>")
    }
}

impl PartialEq for RunHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Debug)]
pub struct ColDef {
    pub name: String,
    pub ty: ColType,
    pub primary_key: bool,
    pub unique: bool,
    pub not_null: bool,
    pub default: Option<Value>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    CreateTable { name: String, if_not_exists: bool, columns: Vec<ColDef>, pk: Vec<String>, uniques: Vec<Vec<String>> },
    CreateIndex { name: String, table: String, columns: Vec<String>, unique: bool, if_not_exists: bool },
    DropTable { name: String, if_exists: bool },
    DropIndex { name: String, if_exists: bool },
    CreateView { name: String, if_not_exists: bool, cols: Vec<String>, sql: String, select: Box<Select> },
    DropView { name: String, if_exists: bool },
    AlterAddColumn { table: String, column: ColDef },
    Insert { table: String, columns: Option<Vec<String>>, rows: Vec<Vec<Expr>>, select: Option<Box<Select>>, conflict: Conflict },
    Select(Box<Select>),
    Update { table: String, sets: Vec<(String, Expr)>, filter: Option<Expr> },
    Delete { table: String, filter: Option<Expr> },
    Begin,
    Commit,
    Rollback,
    Explain(Box<Stmt>),
    Analyze(Option<String>),
    Vacuum,
    Pragma { name: String, arg: Option<String> },
}

/// What an INSERT does when a row violates a PRIMARY KEY / UNIQUE constraint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// fail the statement (the default)
    Abort,
    /// `INSERT OR IGNORE`: skip the offending row
    Ignore,
    /// `INSERT OR REPLACE` / `REPLACE INTO`: delete the rows in the way, then insert
    Replace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOp {
    UnionAll,
    Union,
    Intersect,
    Except,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Select {
    pub distinct: bool,
    pub items: Vec<SelectItem>,
    pub from: Option<TableRef>,
    pub joins: Vec<Join>,
    pub filter: Option<Expr>,
    pub group_by: Vec<Expr>,
    pub having: Option<Expr>,
    pub order_by: Vec<(Expr, bool)>, // (expr, descending)
    pub limit: Option<Expr>,
    pub offset: Option<Expr>,
    /// `UNION` / `INTERSECT` / `EXCEPT` operands; ORDER BY / LIMIT above apply to the whole result
    pub compound: Vec<(SetOp, Select)>,
    /// `WITH name [(cols)] AS (select), ...` in front of this SELECT
    pub ctes: Vec<Cte>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cte {
    pub name: String,
    pub cols: Vec<String>,
    pub select: Select,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SelectItem {
    Star,
    QualStar(String),
    Expr(Expr, Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub name: String,
    pub alias: Option<String>,
    /// `(SELECT ...) AS alias` in FROM; the planner replaces it by a synthetic table name
    pub subquery: Option<Box<Select>>,
}

impl TableRef {
    pub fn visible_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
    Cross,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    pub kind: JoinKind,
    pub table: TableRef,
    pub on: Option<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Concat => "||",
            BinOp::Eq => "=",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "AND",
            BinOp::Or => "OR",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(Value),
    Param(usize), // 0-based
    Column { table: Option<String>, name: String },
    /// Resolved reference to position in the input row (produced by the planner).
    Slot(usize),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    IsNull { expr: Box<Expr>, negated: bool },
    Like { expr: Box<Expr>, pattern: Box<Expr>, negated: bool },
    InList { expr: Box<Expr>, list: Vec<Expr>, negated: bool },
    Between { expr: Box<Expr>, lo: Box<Expr>, hi: Box<Expr>, negated: bool },
    Func { name: String, args: Vec<Expr>, distinct: bool, star: bool },
    /// `func(args) OVER (PARTITION BY ... ORDER BY ...)`; the planner replaces it by a column
    /// computed by a window operator
    Window(Box<WindowCall>),
    Case { whens: Vec<(Expr, Expr)>, else_: Option<Box<Expr>> },
    Cast { expr: Box<Expr>, ty: ColType },
    /// scalar / EXISTS / IN subqueries as parsed (uncorrelated; lowered by the planner)
    Subquery(Box<Select>),
    Exists(Box<Select>),
    InSelect { expr: Box<Expr>, select: Box<Select>, negated: bool },
    /// lowered forms: index into the statement's subquery list, replaced by literals at run time
    SubScalar(usize),
    SubExists(usize),
    SubIn { expr: Box<Expr>, idx: usize, negated: bool },
    /// correlated subquery: `outer` are the enclosing-query expressions it reads; `lhs` is the left side of `IN`
    SubCorr { idx: usize, outer: Vec<Expr>, lhs: Option<Box<Expr>>, negated: bool },
    /// a correlated subquery bound to its runner for this execution
    CorrRun { run: RunHandle, kind: CorrKind, outer: Vec<Expr>, lhs: Option<Box<Expr>>, negated: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowCall {
    pub name: String,
    pub args: Vec<Expr>,
    pub star: bool,
    pub partition: Vec<Expr>,
    /// (expression, descending)
    pub order: Vec<(Expr, bool)>,
}

pub const AGGREGATES: [&str; 5] = ["count", "sum", "avg", "min", "max"];

impl Expr {
    pub fn is_aggregate_call(&self) -> bool {
        matches!(self, Expr::Func { name, args, star, .. }
            if AGGREGATES.contains(&name.as_str()) && (*star || args.len() == 1))
    }

    pub fn contains_aggregate(&self) -> bool {
        if self.is_aggregate_call() {
            return true;
        }
        let mut found = false;
        self.walk(&mut |e| {
            if e.is_aggregate_call() {
                found = true;
            }
        });
        found
    }

    /// Pre-order visit of this node and all children.
    pub fn walk(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Unary(_, e) => e.walk(f),
            Expr::Binary(_, a, b) => {
                a.walk(f);
                b.walk(f);
            }
            Expr::IsNull { expr, .. } => expr.walk(f),
            Expr::Like { expr, pattern, .. } => {
                expr.walk(f);
                pattern.walk(f);
            }
            Expr::InList { expr, list, .. } => {
                expr.walk(f);
                for e in list {
                    e.walk(f);
                }
            }
            Expr::Between { expr, lo, hi, .. } => {
                expr.walk(f);
                lo.walk(f);
                hi.walk(f);
            }
            Expr::Func { args, .. } => {
                for a in args {
                    a.walk(f);
                }
            }
            Expr::Window(w) => {
                for a in w.args.iter().chain(w.partition.iter()).chain(w.order.iter().map(|(e, _)| e)) {
                    a.walk(f);
                }
            }
            Expr::Case { whens, else_ } => {
                for (c, r) in whens {
                    c.walk(f);
                    r.walk(f);
                }
                if let Some(e) = else_ {
                    e.walk(f);
                }
            }
            Expr::Cast { expr, .. } => expr.walk(f),
            Expr::SubCorr { outer, lhs, .. } | Expr::CorrRun { outer, lhs, .. } => {
                for o in outer {
                    o.walk(f);
                }
                if let Some(l) = lhs {
                    l.walk(f);
                }
            }
            Expr::InSelect { expr, .. } | Expr::SubIn { expr, .. } => expr.walk(f),
            Expr::Lit(_) | Expr::Param(_) | Expr::Column { .. } | Expr::Slot(_) | Expr::Subquery(_) | Expr::Exists(_) | Expr::SubScalar(_) | Expr::SubExists(_) => {}
        }
    }

    /// Rebuild the tree bottom-up, replacing nodes via `f` (which sees already-rewritten children).
    pub fn map(&self, f: &mut dyn FnMut(Expr) -> Expr) -> Expr {
        let rebuilt = match self {
            Expr::Unary(op, e) => Expr::Unary(*op, Box::new(e.map(f))),
            Expr::Binary(op, l, r) => Expr::Binary(*op, Box::new(l.map(f)), Box::new(r.map(f))),
            Expr::IsNull { expr, negated } => Expr::IsNull { expr: Box::new(expr.map(f)), negated: *negated },
            Expr::Like { expr, pattern, negated } => Expr::Like { expr: Box::new(expr.map(f)), pattern: Box::new(pattern.map(f)), negated: *negated },
            Expr::InList { expr, list, negated } => {
                let e = Box::new(expr.map(f));
                let l = list.iter().map(|x| x.map(f)).collect();
                Expr::InList { expr: e, list: l, negated: *negated }
            }
            Expr::Between { expr, lo, hi, negated } => {
                let e = Box::new(expr.map(f));
                let l = Box::new(lo.map(f));
                let h = Box::new(hi.map(f));
                Expr::Between { expr: e, lo: l, hi: h, negated: *negated }
            }
            Expr::Func { name, args, distinct, star } => {
                let a = args.iter().map(|x| x.map(f)).collect();
                Expr::Func { name: name.clone(), args: a, distinct: *distinct, star: *star }
            }
            Expr::Window(w) => Expr::Window(Box::new(WindowCall {
                name: w.name.clone(),
                args: w.args.iter().map(|x| x.map(f)).collect(),
                star: w.star,
                partition: w.partition.iter().map(|x| x.map(f)).collect(),
                order: w.order.iter().map(|(x, d)| (x.map(f), *d)).collect(),
            })),
            Expr::Case { whens, else_ } => {
                let w = whens.iter().map(|(c, r)| (c.map(f), r.map(f))).collect();
                let e = else_.as_ref().map(|x| Box::new(x.map(f)));
                Expr::Case { whens: w, else_: e }
            }
            Expr::Cast { expr, ty } => Expr::Cast { expr: Box::new(expr.map(f)), ty: *ty },
            Expr::InSelect { expr, select, negated } => Expr::InSelect { expr: Box::new(expr.map(f)), select: select.clone(), negated: *negated },
            Expr::SubIn { expr, idx, negated } => Expr::SubIn { expr: Box::new(expr.map(f)), idx: *idx, negated: *negated },
            Expr::SubCorr { idx, outer, lhs, negated } => Expr::SubCorr { idx: *idx, outer: outer.iter().map(|x| x.map(f)).collect(), lhs: lhs.as_ref().map(|l| Box::new(l.map(f))), negated: *negated },
            Expr::CorrRun { run, kind, outer, lhs, negated } => Expr::CorrRun { run: run.clone(), kind: *kind, outer: outer.iter().map(|x| x.map(f)).collect(), lhs: lhs.as_ref().map(|l| Box::new(l.map(f))), negated: *negated },
            other => other.clone(),
        };
        f(rebuilt)
    }

    /// Rebuild this node with each direct child replaced by `f(child)` (top-down helper).
    pub fn try_map_children(&self, f: &mut dyn FnMut(&Expr) -> Result<Expr>) -> Result<Expr> {
        Ok(match self {
            Expr::Unary(op, e) => Expr::Unary(*op, Box::new(f(e)?)),
            Expr::Binary(op, l, r) => Expr::Binary(*op, Box::new(f(l)?), Box::new(f(r)?)),
            Expr::IsNull { expr, negated } => Expr::IsNull { expr: Box::new(f(expr)?), negated: *negated },
            Expr::Like { expr, pattern, negated } => Expr::Like { expr: Box::new(f(expr)?), pattern: Box::new(f(pattern)?), negated: *negated },
            Expr::InList { expr, list, negated } => {
                let e = Box::new(f(expr)?);
                let mut l = Vec::new();
                for x in list {
                    l.push(f(x)?);
                }
                Expr::InList { expr: e, list: l, negated: *negated }
            }
            Expr::Between { expr, lo, hi, negated } => Expr::Between { expr: Box::new(f(expr)?), lo: Box::new(f(lo)?), hi: Box::new(f(hi)?), negated: *negated },
            Expr::Func { name, args, distinct, star } => {
                let mut a = Vec::new();
                for x in args {
                    a.push(f(x)?);
                }
                Expr::Func { name: name.clone(), args: a, distinct: *distinct, star: *star }
            }
            Expr::Window(w) => {
                let mut args = Vec::new();
                for x in &w.args {
                    args.push(f(x)?);
                }
                let mut partition = Vec::new();
                for x in &w.partition {
                    partition.push(f(x)?);
                }
                let mut order = Vec::new();
                for (x, d) in &w.order {
                    order.push((f(x)?, *d));
                }
                Expr::Window(Box::new(WindowCall { name: w.name.clone(), args, star: w.star, partition, order }))
            }
            Expr::Case { whens, else_ } => {
                let mut w = Vec::new();
                for (c, r) in whens {
                    w.push((f(c)?, f(r)?));
                }
                let e = match else_ {
                    Some(x) => Some(Box::new(f(x)?)),
                    None => None,
                };
                Expr::Case { whens: w, else_: e }
            }
            Expr::Cast { expr, ty } => Expr::Cast { expr: Box::new(f(expr)?), ty: *ty },
            Expr::InSelect { expr, select, negated } => Expr::InSelect { expr: Box::new(f(expr)?), select: select.clone(), negated: *negated },
            Expr::SubIn { expr, idx, negated } => Expr::SubIn { expr: Box::new(f(expr)?), idx: *idx, negated: *negated },
            Expr::SubCorr { idx, outer, lhs, negated } => {
                let mut o = Vec::new();
                for x in outer {
                    o.push(f(x)?);
                }
                let l = match lhs {
                    Some(x) => Some(Box::new(f(x)?)),
                    None => None,
                };
                Expr::SubCorr { idx: *idx, outer: o, lhs: l, negated: *negated }
            }
            other => other.clone(),
        })
    }

    /// Highest parameter index referenced + 1.
    pub fn param_count(&self) -> usize {
        let mut n = 0;
        self.walk(&mut |e| match e {
            Expr::Param(i) => n = n.max(i + 1),
            Expr::Subquery(s) | Expr::Exists(s) | Expr::InSelect { select: s, .. } => n = n.max(select_param_count(s)),
            _ => {}
        });
        n
    }
}

/// Highest parameter index used anywhere in a SELECT (including nested subqueries) + 1.
pub fn select_param_count(sel: &Select) -> usize {
    let mut n = 0usize;
    let mut see = |e: &Expr| n = n.max(e.param_count());
    for it in &sel.items {
        if let SelectItem::Expr(e, _) = it {
            see(e);
        }
    }
    for j in &sel.joins {
        if let Some(e) = &j.on {
            see(e);
        }
    }
    for e in sel.filter.iter().chain(sel.having.iter()).chain(sel.limit.iter()).chain(sel.offset.iter()) {
        see(e);
    }
    sel.group_by.iter().for_each(&mut see);
    sel.order_by.iter().for_each(|(e, _)| see(e));
    let mut m = n;
    for (_, c) in &sel.compound {
        m = m.max(select_param_count(c));
    }
    for c in &sel.ctes {
        m = m.max(select_param_count(&c.select));
    }
    for t in sel.from.iter().chain(sel.joins.iter().map(|j| &j.table)) {
        if let Some(s) = &t.subquery {
            m = m.max(select_param_count(s));
        }
    }
    m
}
