#!/usr/bin/env python3
"""Generate the shared SQL corpus and record SQLite's answers as the expected output.

Usage: python make_corpus.py [stage ...]   (stages: p3 p4)   default: all

Each corpus file NAME.sql holds one statement per line; NAME.expected holds, per statement:
    Q<TAB>sql
    R<TAB>a|b|c      (one per result row; values rendered like the engine's Value::render)
    OK<TAB>n         (non-SELECT: rows affected)   or   ERR
    END
"""
import os, random, sqlite3, sys

HERE = os.path.dirname(os.path.abspath(__file__))


def render(v):
    if v is None:
        return "NULL"
    if isinstance(v, bytes):
        return "x'" + v.hex() + "'"
    if isinstance(v, float):
        return repr(v)
    return str(v)


def record(name, stmts):
    db = sqlite3.connect(":memory:")
    db.isolation_level = None
    cur = db.cursor()
    out = []
    for sql in stmts:
        out.append("Q\t" + sql)
        try:
            cur.execute(sql)
            if cur.description is not None:
                for row in cur.fetchall():
                    out.append("R\t" + "|".join(render(x) for x in row))
                out.append("OK\t0")
            else:
                out.append("OK\t%d" % max(cur.rowcount, 0))
        except sqlite3.Error:
            out.append("ERR")
        out.append("END")
    with open(os.path.join(HERE, name + ".sql"), "w", newline="\n") as f:
        f.write("\n".join(stmts) + "\n")
    with open(os.path.join(HERE, name + ".expected"), "w", newline="\n") as f:
        f.write("\n".join(out) + "\n")
    print("%s: %d statements" % (name, len(stmts)))


def lit(v):
    if v is None:
        return "NULL"
    if isinstance(v, str):
        return "'" + v.replace("'", "''") + "'"
    return repr(v)


WORDS = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu", "Alpha", "BETA", "o'neil", "x y", ""]


def stage_p3():
    rnd = random.Random(1234)
    s = []
    s.append("CREATE TABLE t1 (id INTEGER PRIMARY KEY, a INTEGER, b REAL, c TEXT, d BOOLEAN)")
    s.append("CREATE TABLE t2 (k TEXT PRIMARY KEY, v INTEGER NOT NULL DEFAULT 5, w TEXT UNIQUE)")
    s.append("CREATE TABLE t3 (x INTEGER, y INTEGER, z TEXT)")  # hidden rowid
    for i in range(1, 301):
        a = rnd.choice([None] + list(range(-20, 40)))
        b = rnd.choice([None, round(rnd.uniform(-50, 50), 3), float(rnd.randint(-5, 5))])
        c = rnd.choice([None] + WORDS)
        d = rnd.choice([None, 0, 1])
        s.append("INSERT INTO t1 VALUES (%d, %s, %s, %s, %s)" % (i, lit(a), lit(b), lit(c), lit(d)))
    for i in range(40):
        s.append("INSERT INTO t2 (k, w) VALUES (%s, %s)" % (lit("key%02d" % i), lit(rnd.choice([None, "w%d" % i]))))
    s.append("INSERT INTO t2 VALUES ('explicit', 99, 'wx')")
    for i in range(60):
        s.append("INSERT INTO t3 VALUES (%s, %s, %s)" % (lit(rnd.choice([None, rnd.randint(0, 5)])), lit(rnd.randint(0, 3)), lit(rnd.choice(WORDS))))
    # constraint failures
    s += [
        "INSERT INTO t1 VALUES (1, 1, 1.0, 'dup', 0)",
        "INSERT INTO t2 VALUES ('key00', 1, 'zzz')",
        "INSERT INTO t2 (k, w) VALUES ('newkey', 'wx')",
        "INSERT INTO t2 VALUES ('nn', NULL, 'q')",
        "INSERT INTO t2 (k, w) VALUES ('ok1', NULL)",
        "INSERT INTO t2 (k, w) VALUES ('ok2', NULL)",
    ]
    # fixed query shapes
    simple = [
        "SELECT * FROM t1 ORDER BY id LIMIT 20",
        "SELECT id, a, c FROM t1 WHERE a IS NULL ORDER BY id",
        "SELECT id FROM t1 WHERE a IS NOT NULL AND b IS NOT NULL ORDER BY id",
        "SELECT DISTINCT c FROM t1 ORDER BY c",
        "SELECT DISTINCT a, d FROM t1 ORDER BY a, d",
        "SELECT id, a + 1, a * 2, a - b, a / 3, a % 4 FROM t1 ORDER BY id LIMIT 60",
        "SELECT id, b / 2, b * b, -b FROM t1 ORDER BY id LIMIT 60",
        "SELECT id, c || '!' , c || a FROM t1 ORDER BY id LIMIT 40",
        "SELECT id, length(c), upper(c), lower(c), substr(c, 2, 3), substr(c, -2) FROM t1 ORDER BY id LIMIT 60",
        "SELECT id, coalesce(a, -1), coalesce(c, 'none'), ifnull(b, 0.5), nullif(a, 5), abs(a) FROM t1 ORDER BY id LIMIT 80",
        "SELECT id, typeof(a), typeof(b), typeof(c), typeof(d) FROM t1 ORDER BY id LIMIT 30",
        "SELECT id FROM t1 WHERE c LIKE 'a%' ORDER BY id",
        "SELECT id FROM t1 WHERE c LIKE '%a' ORDER BY id",
        "SELECT id FROM t1 WHERE c LIKE '_eta' ORDER BY id",
        "SELECT id FROM t1 WHERE c NOT LIKE '%a%' ORDER BY id",
        "SELECT id FROM t1 WHERE a IN (1, 2, 3, NULL) ORDER BY id",
        "SELECT id FROM t1 WHERE a NOT IN (1, 2, 3) ORDER BY id",
        "SELECT id FROM t1 WHERE a BETWEEN 0 AND 10 ORDER BY id",
        "SELECT id FROM t1 WHERE a NOT BETWEEN 0 AND 10 ORDER BY id",
        "SELECT id FROM t1 WHERE NOT (a > 5 OR b < 0) ORDER BY id",
        "SELECT id FROM t1 WHERE a > 5 AND (b < 0 OR c = 'beta') ORDER BY id",
        "SELECT id, CASE WHEN a > 10 THEN 'big' WHEN a > 0 THEN 'small' ELSE 'neg' END FROM t1 ORDER BY id LIMIT 50",
        "SELECT id FROM t1 ORDER BY a, id",
        "SELECT id FROM t1 ORDER BY a DESC, id DESC",
        "SELECT id FROM t1 ORDER BY c, b, id",
        "SELECT id FROM t1 ORDER BY id DESC LIMIT 10 OFFSET 5",
        "SELECT id FROM t1 ORDER BY id LIMIT 0",
        "SELECT id FROM t1 ORDER BY id LIMIT 5 OFFSET 1000",
        "SELECT id, a AS x FROM t1 ORDER BY x, id LIMIT 30",
        "SELECT id, a FROM t1 ORDER BY 2, 1 LIMIT 30",
        "SELECT * FROM t2 ORDER BY k",
        "SELECT k, w FROM t2 WHERE w IS NULL ORDER BY k",
        "SELECT * FROM t3 ORDER BY rowid",
        "SELECT rowid, x, y FROM t3 WHERE rowid BETWEEN 10 AND 20 ORDER BY rowid",
        "SELECT x, y, z FROM t3 WHERE x = y ORDER BY rowid",
        "SELECT 1, 2.5, 'abc', NULL, 1 + 2 * 3, 7 / 2, 7 % 3, -7 / 2, 7.0 / 2",
        "SELECT 1 = 1, 1 = 2, NULL = NULL, NULL IS NULL, 1 < 2, 'a' < 'b', 2 > 1.5",
        "SELECT NULL AND 0, NULL AND 1, NULL OR 1, NULL OR 0, NOT NULL, 1 IN (1, 2), 5 IN (1, NULL)",
        "SELECT id FROM t1 WHERE id = 150",
        "SELECT id, a FROM t1 WHERE id >= 290 ORDER BY id",
        "SELECT id FROM t1 WHERE id > 10 AND id <= 20 ORDER BY id",
        "SELECT id FROM t1 WHERE id < 5 ORDER BY id",
        "SELECT id FROM t1 WHERE 100 > id AND id >= 95 ORDER BY id",
        "SELECT id FROM t1 WHERE id = 1.0 OR id = 2",
        "SELECT id FROM t1 WHERE id BETWEEN 40 AND 45 ORDER BY id DESC",
        "SELECT * FROM t1 WHERE 1 = 0",
        "SELECT * FROM nosuchtable",
        "SELECT nosuchcol FROM t1",
    ]
    s += simple
    # generated predicates
    cols = ["a", "b", "c", "d", "id"]
    cmpops = ["=", "<>", "<", "<=", ">", ">="]
    def atom():
        k = rnd.random()
        if k < 0.35:
            return "a %s %d" % (rnd.choice(cmpops), rnd.randint(-10, 30))
        if k < 0.5:
            return "b %s %s" % (rnd.choice(cmpops), rnd.choice(["0", "1.5", "-2.25", "10"]))
        if k < 0.65:
            return "c %s %s" % (rnd.choice(["=", "<>", "<", ">"]), lit(rnd.choice(WORDS)))
        if k < 0.75:
            return "%s IS %sNULL" % (rnd.choice(cols), rnd.choice(["", "NOT "]))
        if k < 0.85:
            return "id %s %d" % (rnd.choice(cmpops), rnd.randint(1, 300))
        if k < 0.92:
            return "a %s (%s)" % (rnd.choice(["IN", "NOT IN"]), ", ".join(str(rnd.randint(-5, 15)) for _ in range(rnd.randint(1, 4))))
        return "d = %d" % rnd.randint(0, 1)
    def pred(depth=0):
        if depth > 2 or rnd.random() < 0.4:
            return atom()
        op = rnd.choice(["AND", "OR"])
        e = "(%s %s %s)" % (pred(depth + 1), op, pred(depth + 1))
        return "NOT " + e if rnd.random() < 0.15 else e
    for _ in range(220):
        sel = rnd.choice(["id", "id, a", "id, c, b", "*", "id, a + 1, b * 2"])
        q = "SELECT %s FROM t1 WHERE %s ORDER BY id" % (sel, pred())
        if rnd.random() < 0.3:
            q += " LIMIT %d" % rnd.randint(1, 30)
            if rnd.random() < 0.5:
                q += " OFFSET %d" % rnd.randint(0, 20)
        s.append(q)
    # DML then re-check state
    dml = [
        "UPDATE t1 SET a = a + 100 WHERE id <= 10",
        "SELECT id, a FROM t1 WHERE id <= 12 ORDER BY id",
        "UPDATE t1 SET c = c || '_x' WHERE a > 100",
        "SELECT id, c FROM t1 WHERE c LIKE '%_x' ORDER BY id",
        "UPDATE t1 SET a = NULL, d = 1 WHERE id BETWEEN 20 AND 25",
        "SELECT id, a, d FROM t1 WHERE id BETWEEN 18 AND 27 ORDER BY id",
        "UPDATE t1 SET id = id + 1000 WHERE id > 295",
        "SELECT id FROM t1 WHERE id > 290 ORDER BY id",
        "UPDATE t2 SET w = 'wx' WHERE k = 'key01'",
        "UPDATE t2 SET v = v * 2",
        "SELECT k, v FROM t2 ORDER BY k LIMIT 5",
        "DELETE FROM t1 WHERE a IS NULL",
        "SELECT COUNT_STAR_PLACEHOLDER",
        "SELECT id FROM t1 ORDER BY id LIMIT 15",
        "DELETE FROM t1 WHERE id % 2 = 0",
        "SELECT id FROM t1 ORDER BY id LIMIT 15",
        "DELETE FROM t3 WHERE x IS NULL",
        "SELECT rowid, x, y, z FROM t3 ORDER BY rowid",
        "INSERT INTO t3 VALUES (100, 100, 'after')",
        "SELECT rowid, x FROM t3 WHERE x = 100",
        "DELETE FROM t1",
        "SELECT * FROM t1",
        "INSERT INTO t1 (a) VALUES (7)",
        "INSERT INTO t1 (a) VALUES (8)",
        "SELECT id, a FROM t1 ORDER BY id",
    ]
    s += [x for x in dml if "PLACEHOLDER" not in x]
    record("p3_core", s)


def stage_p4():
    rnd = random.Random(777)
    s = []
    s.append("CREATE TABLE dept (id INTEGER PRIMARY KEY, name TEXT NOT NULL, region TEXT)")
    s.append("CREATE TABLE emp (id INTEGER PRIMARY KEY, name TEXT, dept_id INTEGER, salary INTEGER, bonus REAL, active BOOLEAN)")
    s.append("CREATE TABLE proj (id INTEGER PRIMARY KEY, emp_id INTEGER, title TEXT, hours INTEGER)")
    regions = ["north", "south", "east", None]
    for i in range(1, 13):
        s.append("INSERT INTO dept VALUES (%d, %s, %s)" % (i, lit("dept%d" % i), lit(rnd.choice(regions))))
    for i in range(1, 201):
        dept = rnd.choice([None] + list(range(1, 16)))  # some dangling / null
        s.append("INSERT INTO emp VALUES (%d, %s, %s, %s, %s, %d)" % (
            i, lit(rnd.choice(WORDS[:12] + [None])), lit(dept), lit(rnd.choice([None] + [rnd.randint(30, 120) * 1000 for _ in range(5)])),
            lit(rnd.choice([None, round(rnd.uniform(0, 9), 2)])), rnd.randint(0, 1)))
    for i in range(1, 301):
        s.append("INSERT INTO proj VALUES (%d, %s, %s, %d)" % (i, lit(rnd.choice([None] + list(range(1, 230)))), lit("p%d" % rnd.randint(1, 30)), rnd.randint(1, 40)))
    # run the same query set with and without secondary indexes
    queries = [
        "SELECT e.id, e.name, d.name FROM emp e JOIN dept d ON e.dept_id = d.id ORDER BY e.id",
        "SELECT e.id, d.name FROM emp e LEFT JOIN dept d ON e.dept_id = d.id ORDER BY e.id",
        "SELECT d.id, e.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id ORDER BY d.id, e.id",
        "SELECT e.id, p.id FROM emp e INNER JOIN proj p ON p.emp_id = e.id WHERE p.hours > 30 ORDER BY e.id, p.id",
        "SELECT e.id, d.region FROM emp e JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id",
        "SELECT e.id, d.region FROM emp e LEFT JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id",
        "SELECT e.id, d.name, p.title FROM emp e JOIN dept d ON e.dept_id = d.id JOIN proj p ON p.emp_id = e.id ORDER BY e.id, p.id",
        "SELECT e.id, d.name, p.title FROM emp e LEFT JOIN dept d ON e.dept_id = d.id LEFT JOIN proj p ON p.emp_id = e.id WHERE e.id < 40 ORDER BY e.id, p.id",
        "SELECT a.id, b.id FROM dept a JOIN dept b ON a.region = b.region AND a.id < b.id ORDER BY a.id, b.id",
        "SELECT e.id, d.id FROM emp e, dept d WHERE e.dept_id = d.id AND e.salary > 90000 ORDER BY e.id",
        "SELECT COUNT(*) FROM dept d CROSS JOIN dept e",
        "SELECT COUNT(*), COUNT(dept_id), COUNT(salary), SUM(salary), AVG(salary), MIN(salary), MAX(salary) FROM emp",
        "SELECT SUM(bonus), AVG(bonus), MIN(bonus), MAX(bonus), SUM(active), COUNT(DISTINCT dept_id), COUNT(DISTINCT salary) FROM emp",
        "SELECT dept_id, COUNT(*), SUM(salary), AVG(salary), MIN(id), MAX(id) FROM emp GROUP BY dept_id ORDER BY dept_id",
        "SELECT dept_id, COUNT(*) AS n FROM emp GROUP BY dept_id HAVING COUNT(*) > 10 ORDER BY n DESC, dept_id",
        "SELECT dept_id, active, COUNT(*), AVG(bonus) FROM emp GROUP BY dept_id, active ORDER BY dept_id, active",
        "SELECT name, COUNT(*) FROM emp GROUP BY name ORDER BY name",
        "SELECT dept_id, SUM(salary) / COUNT(*), MAX(salary) - MIN(salary) FROM emp WHERE salary IS NOT NULL GROUP BY dept_id ORDER BY dept_id",
        "SELECT d.name, COUNT(e.id), SUM(e.salary) FROM dept d LEFT JOIN emp e ON e.dept_id = d.id GROUP BY d.name ORDER BY d.name",
        "SELECT d.region, COUNT(*), AVG(e.salary) FROM emp e JOIN dept d ON e.dept_id = d.id GROUP BY d.region ORDER BY d.region",
        "SELECT e.id, SUM(p.hours) FROM emp e JOIN proj p ON p.emp_id = e.id GROUP BY e.id HAVING SUM(p.hours) > 60 ORDER BY e.id",
        "SELECT COUNT(*) FROM emp WHERE 1 = 0",
        "SELECT SUM(salary), AVG(salary), MIN(salary), COUNT(*) FROM emp WHERE id < 0",
        "SELECT dept_id FROM emp GROUP BY dept_id ORDER BY dept_id",
        "SELECT DISTINCT dept_id FROM emp ORDER BY dept_id",
        "SELECT active, COUNT(*) FROM emp GROUP BY active ORDER BY COUNT(*) DESC, active",
        "SELECT MAX(salary), MIN(salary) FROM emp WHERE dept_id = 3",
        "SELECT dept_id, COUNT(*) FROM emp WHERE salary > 50000 GROUP BY dept_id HAVING MAX(salary) > 100000 ORDER BY dept_id",
        "SELECT emp_id, COUNT(*), SUM(hours) FROM proj GROUP BY emp_id ORDER BY emp_id LIMIT 10",
        "SELECT title, MIN(hours), MAX(hours), AVG(hours) FROM proj GROUP BY title ORDER BY title",
        "SELECT id FROM emp WHERE dept_id = 5 ORDER BY id",
        "SELECT id FROM emp WHERE dept_id >= 5 AND dept_id <= 7 ORDER BY id",
        "SELECT id FROM emp WHERE dept_id = 5 AND salary > 60000 ORDER BY id",
        "SELECT id FROM emp WHERE salary = 70000 ORDER BY id",
        "SELECT id FROM emp WHERE salary > 100000 ORDER BY salary, id",
        "SELECT id, name FROM emp WHERE name = 'alpha' ORDER BY id",
        "SELECT id FROM proj WHERE emp_id = 17 ORDER BY id",
        "SELECT id FROM proj WHERE emp_id IS NULL ORDER BY id",
        "SELECT id FROM proj WHERE title = 'p3' AND hours > 10 ORDER BY id",
    ]
    s += queries
    # same queries again after creating indexes (results must not change)
    s += [
        "CREATE INDEX emp_dept ON emp (dept_id)",
        "CREATE INDEX emp_salary ON emp (salary)",
        "CREATE INDEX emp_name_dept ON emp (name, dept_id)",
        "CREATE INDEX proj_emp ON proj (emp_id)",
        "CREATE INDEX proj_title_hours ON proj (title, hours)",
        "CREATE UNIQUE INDEX dept_name ON dept (name)",
    ]
    s += queries
    s += ["ANALYZE"]
    s += queries  # same answers with statistics-driven plans
    s += [
        "INSERT INTO dept VALUES (50, 'dept1', 'x')",  # unique index violation
        "CREATE UNIQUE INDEX emp_bad ON emp (dept_id)",  # existing duplicates
        "UPDATE emp SET dept_id = 3 WHERE id <= 30",
        "UPDATE emp SET salary = salary + 1 WHERE dept_id = 3",
        "DELETE FROM emp WHERE dept_id = 4",
        "DELETE FROM proj WHERE emp_id IN (1, 2, 3, 4, 5)",
    ]
    s += queries
    s += [
        "INSERT INTO emp VALUES (1000, 'new', 3, 5000, 1.5, 1)",
        "INSERT INTO emp VALUES (1001, 'new', NULL, NULL, NULL, 0)",
        "SELECT id FROM emp WHERE dept_id = 3 AND id > 900 ORDER BY id",
        "SELECT id FROM emp WHERE dept_id IS NULL AND id > 900 ORDER BY id",
        "ANALYZE emp",
        "SELECT id FROM emp WHERE dept_id = 3 AND id > 900 ORDER BY id",
        "DROP INDEX emp_dept",
        "SELECT dept_id, COUNT(*) FROM emp GROUP BY dept_id ORDER BY dept_id",
        "VACUUM",
        "SELECT dept_id, COUNT(*) FROM emp GROUP BY dept_id ORDER BY dept_id",
    ]
    record("p4_joins_aggs_indexes", s)


def stage_p5():
    rnd = random.Random(55)
    s = []
    s.append("CREATE TABLE a (id INTEGER PRIMARY KEY, x INTEGER, y TEXT)")
    s.append("CREATE TABLE b (id INTEGER PRIMARY KEY, x INTEGER, z REAL)")
    s.append("CREATE TABLE c (k INTEGER, v INTEGER)")
    s.append("CREATE INDEX a_x ON a (x)")
    for i in range(1, 61):
        s.append("INSERT INTO a VALUES (%d, %s, %s)" % (i, lit(rnd.choice([None] + list(range(0, 15)))), lit(rnd.choice([None] + WORDS))))
    for i in range(1, 41):
        s.append("INSERT INTO b VALUES (%d, %s, %s)" % (i, lit(rnd.choice([None] + list(range(5, 25)))), lit(rnd.choice([None, 0.5, 1.5, 2.0, -1.25]))))
    for i in range(30):
        s.append("INSERT INTO c VALUES (%s, %s)" % (lit(rnd.choice([None] + list(range(0, 12)))), rnd.randint(0, 5)))
    q = [
        "SELECT id FROM a WHERE x IN (SELECT x FROM b) ORDER BY id",
        "SELECT id FROM a WHERE x NOT IN (SELECT x FROM b) ORDER BY id",
        "SELECT id FROM a WHERE x NOT IN (SELECT x FROM b WHERE x IS NOT NULL) ORDER BY id",
        "SELECT id FROM a WHERE x IN (SELECT k FROM c WHERE v > 2) ORDER BY id",
        "SELECT id FROM a WHERE id IN (SELECT id FROM b WHERE z > 1) ORDER BY id",
        "SELECT id FROM a WHERE x IN (SELECT 3 UNION SELECT 5) ORDER BY id",
        "SELECT id FROM a WHERE x IN (SELECT x FROM b WHERE 1 = 0) ORDER BY id",
        "SELECT id FROM a WHERE x NOT IN (SELECT x FROM b WHERE 1 = 0) ORDER BY id",
        "SELECT id, x FROM a WHERE x = (SELECT MAX(x) FROM b) ORDER BY id",
        "SELECT id FROM a WHERE x > (SELECT AVG(x) FROM a) ORDER BY id",
        "SELECT (SELECT COUNT(*) FROM b), (SELECT MIN(x) FROM a), (SELECT 7)",
        "SELECT id, (SELECT MAX(z) FROM b) FROM a WHERE id < 5 ORDER BY id",
        "SELECT (SELECT x FROM b WHERE 1 = 0)",
        "SELECT id FROM a WHERE id = (SELECT MAX(id) FROM a)",
        "SELECT id FROM a WHERE x = (SELECT MIN(x) FROM b) + 1 ORDER BY id",
        "SELECT COUNT(*) FROM a WHERE x BETWEEN (SELECT MIN(x) FROM b) AND (SELECT MAX(x) FROM b)",
        "SELECT x, COUNT(*) FROM a WHERE x IN (SELECT x FROM b) GROUP BY x ORDER BY x",
        "SELECT id FROM a WHERE x IN (SELECT x FROM b WHERE x > (SELECT AVG(x) FROM b)) ORDER BY id",
        "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE x > 20) ORDER BY id LIMIT 3",
        "SELECT id FROM a WHERE NOT EXISTS (SELECT 1 FROM b WHERE x > 100) ORDER BY id LIMIT 3",
        "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE x > 100) ORDER BY id",
        "SELECT EXISTS (SELECT 1 FROM a), EXISTS (SELECT 1 FROM a WHERE id < 0)",
        "SELECT x FROM a UNION SELECT x FROM b ORDER BY x",
        "SELECT x FROM a UNION ALL SELECT x FROM b ORDER BY x",
        "SELECT x FROM a INTERSECT SELECT x FROM b ORDER BY x",
        "SELECT x FROM a EXCEPT SELECT x FROM b ORDER BY x",
        "SELECT x FROM b EXCEPT SELECT x FROM a ORDER BY x",
        "SELECT x, y FROM a WHERE x < 4 UNION SELECT x, 'z' FROM b WHERE x < 8 ORDER BY 1, 2",
        "SELECT id FROM a UNION SELECT id FROM b ORDER BY id DESC LIMIT 5",
        "SELECT id FROM a WHERE id < 6 UNION ALL SELECT id FROM b WHERE id < 6 ORDER BY id",
        "SELECT x FROM a UNION SELECT x FROM b UNION SELECT k FROM c ORDER BY x",
        "SELECT x FROM a INTERSECT SELECT x FROM b EXCEPT SELECT k FROM c ORDER BY x",
        "SELECT 1 UNION SELECT 2 UNION SELECT 1 ORDER BY 1",
        "SELECT x AS v FROM a UNION SELECT x FROM b ORDER BY v LIMIT 4 OFFSET 2",
        "SELECT x FROM a UNION SELECT x, id FROM b",
        "SELECT x FROM a ORDER BY x UNION SELECT x FROM b",
        "SELECT CAST(3.9 AS INTEGER), CAST(-3.9 AS INTEGER), CAST('12abc' AS INTEGER), CAST('1e3' AS INTEGER), CAST('  42' AS INTEGER), CAST('abc' AS INTEGER)",
        "SELECT CAST(5 AS TEXT), CAST(2.5 AS TEXT), CAST(1.0 AS TEXT), CAST(7 AS REAL), CAST('2.5xyz' AS REAL), CAST('abc' AS REAL), CAST(NULL AS INTEGER)",
        "SELECT CAST('x' AS BLOB), CAST(65 AS BLOB), CAST(x AS TEXT) || 'u' FROM a WHERE id < 4 ORDER BY id",
        "SELECT id, CAST(x AS REAL) / 2, CAST(y AS INTEGER) FROM a WHERE id < 8 ORDER BY id",
        "SELECT CAST(x AS TEXT) AS t, COUNT(*) FROM a GROUP BY t ORDER BY t",
        "SELECT id FROM a WHERE CAST(x AS TEXT) = '3' ORDER BY id",
        "SELECT replace('hello world', 'o', '0'), replace('abc', '', 'x'), replace(NULL, 'a', 'b'), replace('aaa', 'aa', 'b')",
        "SELECT trim('  hi  '), ltrim('  hi  '), rtrim('  hi  '), trim('xxhixx', 'x'), ltrim('xyxhi', 'xy'), rtrim('hi!!', '!'), trim(NULL)",
        "SELECT instr('hello', 'll'), instr('hello', 'z'), instr('hello', ''), instr(NULL, 'a'), instr(12345, 34)",
        "SELECT id, replace(y, 'a', 'A'), trim(y), instr(y, 'e') FROM a WHERE id < 12 ORDER BY id",
        "CREATE TABLE d (id INTEGER PRIMARY KEY, x INTEGER, y TEXT)",
        "INSERT INTO d SELECT id, x, y FROM a WHERE id <= 10",
        "SELECT id, x, y FROM d ORDER BY id",
        "INSERT INTO d (x, y) SELECT x + 100, y FROM d WHERE x IS NOT NULL",
        "SELECT COUNT(*), SUM(x) FROM d",
        "INSERT INTO d SELECT * FROM d",
        "INSERT INTO d (id, x) SELECT id + 1000, x FROM a WHERE id <= 5",
        "SELECT id, x, y FROM d WHERE id > 1000 ORDER BY id",
        "INSERT INTO d (x) SELECT x, y FROM a",
        "INSERT INTO d (id, x) VALUES ((SELECT MAX(id) FROM d) + 1, (SELECT COUNT(*) FROM a))",
        "SELECT id, x FROM d ORDER BY id DESC LIMIT 2",
        "UPDATE d SET x = (SELECT MAX(x) FROM b) WHERE id <= 3",
        "SELECT id, x FROM d WHERE id <= 4 ORDER BY id",
        "UPDATE d SET y = 'big' WHERE x IN (SELECT x FROM b WHERE x > 18)",
        "SELECT COUNT(*) FROM d WHERE y = 'big'",
        "DELETE FROM d WHERE id IN (SELECT id FROM a WHERE x IS NULL)",
        "DELETE FROM d WHERE x > (SELECT AVG(x) FROM d)",
        "SELECT COUNT(*) FROM d",
        "DELETE FROM d WHERE NOT EXISTS (SELECT 1 FROM a WHERE a.id = 9999)",
        "SELECT COUNT(*) FROM d",
    ]
    s += q
    record("p5_subqueries_sets", s)


def p6_base():
    rnd = random.Random(66)
    s = []
    s.append("CREATE TABLE a (id INTEGER PRIMARY KEY, x INTEGER, y TEXT)")
    s.append("CREATE TABLE b (id INTEGER PRIMARY KEY, x INTEGER, z REAL)")
    s.append("CREATE TABLE c (k INTEGER, v INTEGER)")
    s.append("CREATE INDEX a_x ON a (x)")
    for i in range(1, 41):
        s.append("INSERT INTO a VALUES (%d, %s, %s)" % (i, lit(rnd.choice([None] + list(range(0, 10)))), lit(rnd.choice([None] + WORDS))))
    for i in range(1, 31):
        s.append("INSERT INTO b VALUES (%d, %s, %s)" % (i, lit(rnd.choice([None] + list(range(3, 15)))), lit(rnd.choice([None, 0.5, 1.5, 2.0, -1.25]))))
    for i in range(24):
        s.append("INSERT INTO c VALUES (%s, %s)" % (lit(rnd.choice([None] + list(range(0, 8)))), rnd.randint(0, 5)))
    return s


def stage_p6():
    s = p6_base()
    q = [
        # CTEs
        "WITH t AS (SELECT x, COUNT(*) AS n FROM a GROUP BY x) SELECT x, n FROM t WHERE n > 2 ORDER BY x",
        "WITH t AS (SELECT id, x FROM a WHERE x IS NOT NULL) SELECT COUNT(*) FROM t",
        "WITH t(p, q) AS (SELECT id, x FROM a) SELECT p, q FROM t WHERE p < 6 ORDER BY p",
        "WITH t AS (SELECT x FROM a), u AS (SELECT x FROM b) SELECT COUNT(*) FROM t JOIN u ON t.x = u.x",
        "WITH t AS (SELECT x, id FROM a WHERE id < 20), u AS (SELECT x, COUNT(*) AS n FROM t GROUP BY x) SELECT x, n FROM u ORDER BY x",
        "WITH t AS (SELECT id, x FROM a) SELECT t1.id, t2.id FROM t t1 JOIN t t2 ON t1.x = t2.x AND t1.id < t2.id WHERE t1.id < 8 ORDER BY t1.id, t2.id",
        "WITH t AS (SELECT id FROM a) SELECT id FROM b WHERE id IN (SELECT id FROM t WHERE id > 25) ORDER BY id",
        "WITH t AS (SELECT x FROM a WHERE x IS NOT NULL) SELECT x FROM t UNION SELECT x FROM b ORDER BY 1",
        "WITH t AS (SELECT 1 AS one) SELECT one + 1 FROM t",
        "WITH t AS (SELECT id, y FROM a) SELECT t.y, b.z FROM t JOIN b ON t.id = b.id WHERE b.z > 1 ORDER BY t.id",
        "WITH t AS (SELECT x, SUM(v) AS sv FROM a JOIN c ON a.x = c.k GROUP BY x) SELECT x, sv FROM t ORDER BY sv DESC, x LIMIT 5",
        "WITH t AS (SELECT * FROM a) SELECT COUNT(*), MAX(id) FROM t",
        "WITH t AS (SELECT id FROM a WHERE id < 0) SELECT COUNT(*) FROM t",
        "WITH a AS (SELECT 99 AS id) SELECT id FROM a",
        "WITH t(p) AS (SELECT id, x FROM a) SELECT * FROM t",
        # subqueries in FROM
        "SELECT n FROM (SELECT COUNT(*) AS n FROM a) AS s",
        "SELECT s.x, s.n FROM (SELECT x, COUNT(*) AS n FROM a GROUP BY x) s WHERE s.n > 2 ORDER BY s.x",
        "SELECT id FROM (SELECT id, x FROM a WHERE x > 3) WHERE id < 15 ORDER BY id",
        "SELECT a.id, s.m FROM a JOIN (SELECT x, MAX(id) AS m FROM b GROUP BY x) s ON a.x = s.x ORDER BY a.id, s.m",
        "SELECT COUNT(*) FROM (SELECT x FROM a) p JOIN (SELECT x FROM b) q ON p.x = q.x",
        "SELECT t.id FROM (SELECT id FROM a ORDER BY id DESC LIMIT 3) t ORDER BY t.id",
        "SELECT * FROM (SELECT id, x FROM a WHERE id < 4) ORDER BY id",
        "SELECT q.s FROM (SELECT SUM(x) AS s FROM (SELECT x FROM a WHERE x IS NOT NULL)) q",
        "SELECT id FROM a WHERE id IN (SELECT id FROM (SELECT id FROM b WHERE id > 20)) ORDER BY id",
        "SELECT COUNT(*) FROM (SELECT DISTINCT x FROM a)",
        "SELECT x FROM (SELECT x FROM a UNION ALL SELECT x FROM b) WHERE x = 5",
        "SELECT u.v FROM (SELECT k, SUM(v) AS v FROM c GROUP BY k) u WHERE u.k IS NOT NULL ORDER BY u.k",
        # views
        "CREATE VIEW v1 AS SELECT x, COUNT(*) AS n FROM a GROUP BY x",
        "SELECT * FROM v1 WHERE n > 2 ORDER BY x",
        "SELECT COUNT(*) FROM v1",
        "CREATE VIEW v2 (p, q) AS SELECT id, x FROM a WHERE x IS NOT NULL",
        "SELECT p, q FROM v2 WHERE p < 8 ORDER BY p",
        "SELECT * FROM v2 WHERE p = 3",
        "CREATE VIEW v3 AS SELECT v1.x AS x, v1.n AS n, b.z AS z FROM v1 JOIN b ON b.x = v1.x",
        "SELECT COUNT(*), SUM(n) FROM v3",
        "SELECT x, n FROM v3 WHERE z > 1 ORDER BY x, n LIMIT 6",
        "CREATE VIEW v4 AS SELECT id FROM a WHERE id <= 5",
        "SELECT t1.id, t2.id FROM v4 t1 JOIN v4 t2 ON t2.id = t1.id + 1 ORDER BY t1.id",
        "SELECT id FROM b WHERE id IN (SELECT id FROM v4) ORDER BY id",
        "SELECT a.id FROM a JOIN v4 ON a.id = v4.id ORDER BY a.id",
        "WITH w AS (SELECT id FROM v4) SELECT COUNT(*) FROM w",
        "CREATE VIEW v1 AS SELECT 1",
        "CREATE VIEW IF NOT EXISTS v1 AS SELECT 1",
        "CREATE VIEW a AS SELECT 1",
        "CREATE TABLE v1 (k INTEGER)",
        "INSERT INTO a SELECT * FROM v1",
        "SELECT COUNT(*) FROM a",
        "SELECT * FROM v1 WHERE n > 2 ORDER BY x",
        "DROP VIEW v4",
        "SELECT * FROM v4",
        "DROP VIEW v4",
        "DROP VIEW IF EXISTS v4",
        "DROP VIEW IF EXISTS nothere",
        # conflict clauses
        "CREATE TABLE d (id INTEGER PRIMARY KEY, u TEXT UNIQUE, n INTEGER NOT NULL DEFAULT 0)",
        "INSERT INTO d VALUES (1, 'a', 1), (2, 'b', 2), (3, 'c', 3)",
        "INSERT OR REPLACE INTO d VALUES (2, 'z', 20)",
        "SELECT * FROM d ORDER BY id",
        "INSERT OR REPLACE INTO d VALUES (9, 'a', 90)",
        "SELECT * FROM d ORDER BY id",
        "INSERT OR REPLACE INTO d VALUES (3, 'a', 33)",
        "SELECT * FROM d ORDER BY id",
        "INSERT OR IGNORE INTO d VALUES (3, 'new', 5), (4, 'a', 6), (5, 'e', 7)",
        "SELECT * FROM d ORDER BY id",
        "INSERT OR IGNORE INTO d (id, u, n) VALUES (6, 'f', NULL)",
        "INSERT OR IGNORE INTO d (id, u) VALUES (6, 'f')",
        "SELECT * FROM d ORDER BY id",
        "REPLACE INTO d VALUES (5, 'e2', 70)",
        "INSERT OR ABORT INTO d VALUES (5, 'x', 1)",
        "INSERT INTO d VALUES (5, 'x', 1)",
        "INSERT INTO d VALUES (50, 'e2', 1)",
        "SELECT * FROM d ORDER BY id",
        "INSERT OR REPLACE INTO d VALUES (20, 'q', 1), (20, 'r', 2)",
        "INSERT OR REPLACE INTO d VALUES (21, 'r', 3)",
        "SELECT * FROM d ORDER BY id",
        "INSERT OR REPLACE INTO d SELECT id + 100, u || 'x', n FROM d",
        "SELECT COUNT(*) FROM d",
        "INSERT OR IGNORE INTO d SELECT id, u, n FROM d",
        "SELECT COUNT(*) FROM d",
        "INSERT OR REPLACE INTO d SELECT id, 'same', n FROM d WHERE id < 3",
        "SELECT * FROM d WHERE id < 5 OR u = 'same' ORDER BY id",
        "SELECT COUNT(*) FROM d WHERE u = 'a'",
        # ALTER TABLE ADD COLUMN
        "ALTER TABLE a ADD COLUMN w INTEGER DEFAULT 7",
        "SELECT id, w FROM a WHERE id < 5 ORDER BY id",
        "INSERT INTO a VALUES (500, 1, 'new', 99)",
        "INSERT INTO a (id, x, y) VALUES (501, 2, 'dflt')",
        "SELECT id, w FROM a WHERE id >= 500 ORDER BY id",
        "SELECT w, COUNT(*) FROM a GROUP BY w ORDER BY w",
        "UPDATE a SET w = w + 1 WHERE id IN (1, 2, 500)",
        "SELECT id, w FROM a WHERE id IN (1, 2, 3, 500) ORDER BY id",
        "CREATE INDEX a_w ON a (w)",
        "SELECT COUNT(*) FROM a WHERE w = 7",
        "SELECT COUNT(*) FROM a WHERE w = 8",
        "ALTER TABLE a ADD COLUMN note TEXT",
        "SELECT id, note FROM a WHERE id < 3 ORDER BY id",
        "SELECT COUNT(*) FROM a WHERE note IS NULL",
        "ALTER TABLE a ADD COLUMN flag INTEGER NOT NULL DEFAULT 0",
        "SELECT SUM(flag), MIN(flag) FROM a",
        "ALTER TABLE a ADD flag2 REAL DEFAULT 1.5",
        "SELECT id, w, note, flag, flag2 FROM a WHERE id = 3",
        "SELECT * FROM a WHERE id = 500",
        "ALTER TABLE a ADD COLUMN bad INTEGER NOT NULL",
        "ALTER TABLE a ADD COLUMN bad2 INTEGER UNIQUE",
        "ALTER TABLE a ADD COLUMN bad3 INTEGER PRIMARY KEY",
        "ALTER TABLE a ADD COLUMN w TEXT",
        "ALTER TABLE nosuch ADD COLUMN q INTEGER",
        "ALTER TABLE c ADD COLUMN extra INTEGER DEFAULT 5",
        "SELECT k, v, extra FROM c ORDER BY k, v LIMIT 5",
        "INSERT INTO c VALUES (100, 100, 1)",
        "INSERT INTO c (k, v) VALUES (101, 101)",
        "SELECT k, v, extra FROM c WHERE k >= 100 ORDER BY k",
        "SELECT SUM(extra) FROM c",
        "DELETE FROM a WHERE w = 7",
        "SELECT COUNT(*), SUM(w) FROM a",
        "CREATE VIEW va AS SELECT id, w FROM a WHERE w > 1",
        "SELECT COUNT(*) FROM va",
        "WITH t AS (SELECT id, note FROM a) SELECT COUNT(*) FROM t WHERE note IS NULL",
        # RIGHT / FULL joins
        "CREATE TABLE jl (k INTEGER, lv TEXT)",
        "CREATE TABLE jr (k INTEGER, rv TEXT)",
        "CREATE TABLE je (k INTEGER, ev TEXT)",
        "INSERT INTO jl VALUES (1, 'a'), (1, 'a2'), (2, 'b'), (3, 'c'), (NULL, 'n'), (7, 'g')",
        "INSERT INTO jr VALUES (1, 'x'), (2, 'y'), (2, 'y2'), (4, 'z'), (NULL, 'm'), (8, 'h')",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT JOIN jr ON jl.k = jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT OUTER JOIN jr ON jl.k = jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL JOIN jr ON jl.k = jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL OUTER JOIN jr ON jl.k = jr.k ORDER BY 1, 2, 3, 4",
        "SELECT * FROM jl RIGHT JOIN jr ON jl.k = jr.k ORDER BY rv, lv",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT JOIN jr ON jl.k < jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL JOIN jr ON jl.k < jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT JOIN jr ON jl.k = jr.k AND rv = 'y2' ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL JOIN jr ON jl.k = jr.k AND lv <> 'a2' ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT JOIN jr ON jl.k = jr.k WHERE lv IS NULL ORDER BY 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL JOIN jr ON jl.k = jr.k WHERE rv IS NULL ORDER BY 1, 2",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL JOIN jr ON jl.k = jr.k WHERE jl.k IS NULL OR jr.k IS NULL ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT JOIN jr ON jl.k = jr.k WHERE jr.k > 1 ORDER BY 1, 2, 3, 4",
        "SELECT COUNT(*), COUNT(jl.k), COUNT(jr.k) FROM jl FULL JOIN jr ON jl.k = jr.k",
        "SELECT COUNT(*), COUNT(jl.k), COUNT(jr.k) FROM jl RIGHT JOIN jr ON jl.k = jr.k",
        "SELECT jr.k, COUNT(lv) FROM jl RIGHT JOIN jr ON jl.k = jr.k GROUP BY jr.k ORDER BY jr.k",
        "SELECT jl.k, lv, jr.k, rv, ev FROM jl RIGHT JOIN jr ON jl.k = jr.k LEFT JOIN je ON je.k = jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv, je.k FROM jl LEFT JOIN jr ON jl.k = jr.k RIGHT JOIN je ON je.k = jr.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv FROM jl FULL JOIN jr ON jl.k = jr.k JOIN jl AS j2 ON j2.k = jl.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, jr.k, rv, ev FROM jl JOIN jr ON jl.k = jr.k FULL JOIN je ON je.k = jr.k ORDER BY 1, 2, 3, 4, 5",
        "SELECT jl.k, lv, ev FROM jl RIGHT JOIN je ON jl.k = je.k ORDER BY 1, 2",
        "SELECT jl.k, lv, ev FROM je RIGHT JOIN jl ON jl.k = je.k ORDER BY 1, 2",
        "SELECT jl.k, lv, ev FROM jl FULL JOIN je ON jl.k = je.k ORDER BY 1, 2",
        "SELECT jl.k, lv, ev FROM je FULL JOIN jl ON jl.k = je.k ORDER BY 1, 2",
        "SELECT x.k, y.k FROM jl x FULL JOIN jl y ON x.k = y.k + 1 ORDER BY 1, 2",
        "WITH t AS (SELECT k, rv FROM jr WHERE k < 3) SELECT jl.k, lv, t.k, rv FROM jl FULL JOIN t ON jl.k = t.k ORDER BY 1, 2, 3, 4",
        "SELECT jl.k, lv, s.m FROM jl RIGHT JOIN (SELECT k, MAX(rv) AS m FROM jr GROUP BY k) s ON jl.k = s.k ORDER BY 1, 2, 3",
        "SELECT jl.k, lv, jr.k, rv FROM jl RIGHT JOIN jr ON jl.k = jr.k ORDER BY 1, 2, 3, 4 LIMIT 4",
        "SELECT DISTINCT jr.k FROM jl RIGHT JOIN jr ON jl.k = jr.k ORDER BY 1",
    ]
    # window functions
    wr = random.Random(77)
    q.append("CREATE TABLE jw (id INTEGER PRIMARY KEY, g INTEGER, o INTEGER, v INTEGER, s TEXT)")
    for i in range(1, 31):
        q.append("INSERT INTO jw VALUES (%d, %s, %s, %s, %s)" % (i, lit(wr.choice([1, 2, 3, None])), lit(wr.choice([None] + list(range(0, 6)))), lit(wr.choice([None] + list(range(-3, 9)))), lit(wr.choice([None, "p", "q", "r"]))))
    q += [
        "SELECT id, row_number() OVER (ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, row_number() OVER (ORDER BY o, id) FROM jw ORDER BY id",
        "SELECT id, g, row_number() OVER (PARTITION BY g ORDER BY o DESC, id) FROM jw ORDER BY id",
        "SELECT id, o, rank() OVER (ORDER BY o) FROM jw ORDER BY id",
        "SELECT id, o, dense_rank() OVER (ORDER BY o) FROM jw ORDER BY id",
        "SELECT id, g, o, rank() OVER (PARTITION BY g ORDER BY o DESC), dense_rank() OVER (PARTITION BY g ORDER BY o DESC) FROM jw ORDER BY id",
        "SELECT id, o, percent_rank() OVER (ORDER BY o), cume_dist() OVER (ORDER BY o) FROM jw ORDER BY id",
        "SELECT id, ntile(4) OVER (ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, g, ntile(3) OVER (PARTITION BY g ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, ntile(50) OVER (ORDER BY id) FROM jw ORDER BY id LIMIT 8",
        "SELECT id, v, lag(v) OVER (ORDER BY id), lead(v) OVER (ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, g, v, lag(v, 2) OVER (PARTITION BY g ORDER BY id), lead(v, 2, -99) OVER (PARTITION BY g ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, lag(v, 0) OVER (ORDER BY id), lag(v, 1, 0) OVER (ORDER BY id DESC) FROM jw ORDER BY id",
        "SELECT id, g, first_value(v) OVER (PARTITION BY g ORDER BY id), last_value(v) OVER (PARTITION BY g ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, g, first_value(v) OVER (PARTITION BY g), last_value(v) OVER (PARTITION BY g) FROM jw ORDER BY id",
        "SELECT id, g, o, last_value(id) OVER (PARTITION BY g ORDER BY o) FROM jw ORDER BY id",
        "SELECT id, g, sum(v) OVER (PARTITION BY g), count(v) OVER (PARTITION BY g), count(*) OVER (PARTITION BY g) FROM jw ORDER BY id",
        "SELECT id, g, avg(v) OVER (PARTITION BY g), min(v) OVER (PARTITION BY g), max(v) OVER (PARTITION BY g) FROM jw ORDER BY id",
        "SELECT id, o, sum(v) OVER (ORDER BY o), count(*) OVER (ORDER BY o) FROM jw ORDER BY id",
        "SELECT id, g, o, sum(v) OVER (PARTITION BY g ORDER BY o), max(v) OVER (PARTITION BY g ORDER BY o), min(s) OVER (PARTITION BY g ORDER BY o) FROM jw ORDER BY id",
        "SELECT id, avg(v) OVER (ORDER BY id) FROM jw ORDER BY id",
        "SELECT id, sum(v * 2 + 1) OVER (PARTITION BY g ORDER BY id DESC) FROM jw ORDER BY id",
        "SELECT id, count(*) OVER () FROM jw ORDER BY id LIMIT 3",
        "SELECT id, sum(v) OVER () FROM jw ORDER BY id LIMIT 3",
        "SELECT id, count(*) OVER (PARTITION BY g, s) FROM jw ORDER BY id",
        "SELECT id, count(*) OVER (PARTITION BY o % 2) FROM jw ORDER BY id",
        "SELECT id, row_number() OVER (ORDER BY id) + 100, rank() OVER (ORDER BY o) * 2 FROM jw ORDER BY id LIMIT 6",
        "SELECT id FROM jw ORDER BY row_number() OVER (ORDER BY v DESC, id) LIMIT 5",
        "SELECT id, v FROM jw ORDER BY sum(v) OVER (PARTITION BY g), id",
        "SELECT * FROM (SELECT id, g, v, rank() OVER (PARTITION BY g ORDER BY v DESC, id) AS rk FROM jw) WHERE rk <= 2 ORDER BY g, rk",
        "WITH t AS (SELECT id, g, sum(v) OVER (PARTITION BY g) AS gs FROM jw) SELECT DISTINCT g, gs FROM t ORDER BY g",
        "SELECT jw.id, jl.lv, row_number() OVER (PARTITION BY jl.k ORDER BY jw.id) FROM jw JOIN jl ON jw.g = jl.k ORDER BY jw.id, jl.lv",
        "SELECT g, row_number() OVER (ORDER BY g) FROM jw WHERE id < 6 ORDER BY id",
        "SELECT DISTINCT g, sum(v) OVER (PARTITION BY g) FROM jw ORDER BY g",
        "SELECT id, sum(v) OVER (PARTITION BY g ORDER BY id) AS run FROM jw WHERE g = 2 ORDER BY id",
        "SELECT * FROM (SELECT g, COUNT(*) AS n FROM jw GROUP BY g) ORDER BY g",
        "SELECT g, n, rank() OVER (ORDER BY n DESC, g) FROM (SELECT g, COUNT(*) AS n FROM jw GROUP BY g) ORDER BY g",
        "SELECT id FROM jw WHERE row_number() OVER (ORDER BY id) = 1",
        "SELECT id, nosuchfn() OVER (ORDER BY id) FROM jw",
        "SELECT id, row_number(1) OVER (ORDER BY id) FROM jw",
        "SELECT id, sum(row_number() OVER (ORDER BY id)) OVER () FROM jw",
        "SELECT id, ntile(0) OVER (ORDER BY id) FROM jw",
    ]
    # correlated subqueries
    cr = random.Random(88)
    q.append("CREATE TABLE ca (id INTEGER PRIMARY KEY, g INTEGER, v INTEGER)")
    q.append("CREATE TABLE cb (id INTEGER PRIMARY KEY, g INTEGER, w INTEGER)")
    q.append("CREATE INDEX cb_g ON cb (g)")
    for i in range(1, 25):
        q.append("INSERT INTO ca VALUES (%d, %s, %s)" % (i, lit(cr.choice([None, 1, 2, 3, 4, 5])), lit(cr.choice([None] + list(range(0, 12))))))
    for i in range(1, 30):
        q.append("INSERT INTO cb VALUES (%d, %s, %s)" % (i, lit(cr.choice([None, 1, 2, 3, 6, 7])), lit(cr.choice([None] + list(range(0, 12))))))
    q += [
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g) ORDER BY id",
        "SELECT id FROM ca WHERE NOT EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g) ORDER BY id",
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g AND cb.w > ca.v) ORDER BY id",
        "SELECT id, (SELECT MAX(w) FROM cb WHERE cb.g = ca.g) FROM ca ORDER BY id",
        "SELECT id, (SELECT COUNT(*) FROM cb WHERE cb.g = ca.g) FROM ca ORDER BY id",
        "SELECT id, (SELECT SUM(w) FROM cb WHERE cb.g = ca.g AND cb.w < ca.v) FROM ca ORDER BY id",
        "SELECT id FROM ca WHERE v > (SELECT AVG(w) FROM cb WHERE cb.g = ca.g) ORDER BY id",
        "SELECT id FROM ca WHERE v IN (SELECT w FROM cb WHERE cb.g = ca.g) ORDER BY id",
        "SELECT id FROM ca WHERE v NOT IN (SELECT w FROM cb WHERE cb.g = ca.g) ORDER BY id",
        "SELECT id FROM ca WHERE v NOT IN (SELECT w FROM cb WHERE cb.g = ca.g AND w IS NOT NULL) ORDER BY id",
        "SELECT id FROM ca AS o WHERE EXISTS (SELECT 1 FROM cb WHERE cb.g = o.g AND cb.id < o.id) ORDER BY id",
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g + 1) ORDER BY id",
        "SELECT id FROM ca ORDER BY (SELECT COUNT(*) FROM cb WHERE cb.g = ca.g), id",
        "SELECT g, (SELECT MAX(w) FROM cb WHERE cb.g = ca.g) FROM ca GROUP BY g ORDER BY g",
        "SELECT g, COUNT(*), (SELECT COUNT(*) FROM cb WHERE cb.g = ca.g) FROM ca GROUP BY g ORDER BY g",
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g AND cb.w IN (SELECT v FROM ca WHERE v > 5)) ORDER BY id",
        "SELECT id FROM ca a1 WHERE v = (SELECT MAX(v) FROM ca a2 WHERE a2.g = a1.g) ORDER BY id",
        "SELECT id, (SELECT w FROM cb WHERE cb.g = ca.g ORDER BY w DESC, id LIMIT 1) FROM ca ORDER BY id",
        "SELECT id, (SELECT id FROM cb WHERE cb.g = ca.g ORDER BY id LIMIT 1) FROM ca ORDER BY id",
        "WITH t AS (SELECT g, MAX(w) AS m FROM cb GROUP BY g) SELECT id FROM ca WHERE v < (SELECT m FROM t WHERE t.g = ca.g) ORDER BY id",
        "SELECT id, EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g) FROM ca ORDER BY id",
        "SELECT COUNT(*) FROM ca WHERE (SELECT COUNT(*) FROM cb WHERE cb.g = ca.g) >= 3",
        "SELECT ca.id, x.c FROM ca JOIN (SELECT g, COUNT(*) AS c FROM cb GROUP BY g) x ON x.g = ca.g WHERE x.c > (SELECT COUNT(*) FROM ca c2 WHERE c2.g = ca.g) ORDER BY ca.id",
        "SELECT id FROM ca WHERE (SELECT COUNT(*) FROM cb WHERE cb.g = ca.g AND cb.w = ca.v) > 0 ORDER BY id",
        "SELECT id FROM ca WHERE g IN (SELECT g FROM cb WHERE cb.w > ca.v) ORDER BY id",
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb, ca c3 WHERE cb.g = ca.g AND c3.id = cb.id) ORDER BY id",
        "UPDATE ca SET v = v + 100 WHERE EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g AND cb.w > 8)",
        "SELECT id, v FROM ca WHERE id < 8 ORDER BY id",
        "UPDATE ca SET v = (SELECT MAX(w) FROM cb WHERE cb.g = ca.g) WHERE id < 6",
        "SELECT id, v FROM ca WHERE id < 8 ORDER BY id",
        "DELETE FROM ca WHERE NOT EXISTS (SELECT 1 FROM cb WHERE cb.g = ca.g)",
        "SELECT COUNT(*) FROM ca",
        "DELETE FROM ca WHERE id IN (SELECT id FROM cb WHERE cb.g = ca.g AND cb.w > 9)",
        "SELECT COUNT(*) FROM ca",
        "INSERT INTO cb SELECT id + 100, g, (SELECT COUNT(*) FROM ca WHERE ca.g = cb.g) FROM cb WHERE id < 5",
        "SELECT id, g, w FROM cb WHERE id > 100 ORDER BY id",
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb WHERE g = ca.g) ORDER BY id",
        "SELECT id FROM ca WHERE EXISTS (SELECT 1 FROM cb WHERE cb.nosuch = ca.g)",
    ]
    s += q
    record("p6_advanced", s)


def p7_base():
    s = p6_base()
    s.append("CREATE TABLE d1 (id INTEGER PRIMARY KEY, g INTEGER, name TEXT)")
    s.append("CREATE TABLE d2 (g INTEGER, name TEXT, score INTEGER)")
    s.append("CREATE TABLE d3 (g INTEGER, extra TEXT)")
    for i in range(1, 13):
        s.append("INSERT INTO d1 VALUES (%d, %d, 'n%d')" % (i, i % 5, i % 4))
    for i in range(10):
        s.append("INSERT INTO d2 VALUES (%d, 'n%d', %d)" % (i % 6, i % 3, i * 7 % 11))
    for i in range(7):
        s.append("INSERT INTO d3 VALUES (%d, 'e%d')" % (i % 4, i))
    s.append("INSERT INTO d2 VALUES (NULL, 'n1', 3)")
    s.append("INSERT INTO d1 VALUES (50, NULL, 'n1')")
    return s


P7 = []


def stage_p7():
    s = p7_base()
    s += P7
    record("p7_more", s)

P7 += [
    # USING / NATURAL joins
    "SELECT d1.id, score FROM d1 JOIN d2 USING (g) ORDER BY d1.id, score",
    "SELECT * FROM d1 JOIN d2 USING (g) ORDER BY id, score",
    "SELECT g, id, score FROM d1 JOIN d2 USING (g) ORDER BY id, score",
    "SELECT * FROM d1 JOIN d2 USING (g, name) ORDER BY id, score",
    "SELECT * FROM d1 LEFT JOIN d2 USING (g) ORDER BY id, score",
    "SELECT * FROM d1 NATURAL JOIN d2 ORDER BY id, score",
    "SELECT * FROM d1 NATURAL LEFT JOIN d2 ORDER BY id, score",
    "SELECT * FROM d1 NATURAL JOIN d3 ORDER BY id, extra",
    "SELECT COUNT(*) FROM d1 NATURAL JOIN d2",
    "SELECT d1.*, extra FROM d1 JOIN d3 USING (g) ORDER BY id, extra",
    "SELECT g, COUNT(*) FROM d1 JOIN d3 USING (g) GROUP BY g ORDER BY g",
    "SELECT id FROM d1 JOIN d2 USING (g) WHERE g = 2 ORDER BY id, score",
    "SELECT * FROM d1 JOIN d2 USING (g) JOIN d3 USING (g) ORDER BY id, score, extra",
    "SELECT * FROM d3 NATURAL JOIN d1 NATURAL JOIN d2 ORDER BY id, score, extra",
    "SELECT * FROM d1 JOIN d2 USING (nosuch)",
    "SELECT * FROM d1 JOIN d2 USING (id)",
    "SELECT COUNT(*) FROM a NATURAL JOIN c",
    "SELECT COUNT(*) FROM a NATURAL JOIN b",
    "SELECT * FROM d2 NATURAL JOIN d3 ORDER BY score, extra",
]

P7 += [
    # INSERT OR FAIL / ROLLBACK
    "CREATE TABLE f1 (id INTEGER PRIMARY KEY, u TEXT UNIQUE, n INTEGER NOT NULL DEFAULT 0)",
    "INSERT INTO f1 VALUES (1, 'a', 1), (2, 'b', 2)",
    "INSERT OR FAIL INTO f1 VALUES (3, 'c', 3), (2, 'dup', 4), (5, 'e', 5)",
    "SELECT id, u, n FROM f1 ORDER BY id",
    "INSERT OR ABORT INTO f1 VALUES (6, 'f', 6), (1, 'dup', 7)",
    "SELECT id, u, n FROM f1 ORDER BY id",
    "INSERT OR FAIL INTO f1 VALUES (7, 'g', 7), (8, 'a', 8)",
    "SELECT id, u, n FROM f1 ORDER BY id",
    "INSERT OR FAIL INTO f1 (id, u, n) VALUES (9, 'h', NULL)",
    "INSERT OR FAIL INTO f1 VALUES (10, 'j', 10)",
    "INSERT OR ROLLBACK INTO f1 VALUES (11, 'k', 11), (1, 'dup', 1)",
    "SELECT COUNT(*) FROM f1",
    "INSERT OR ROLLBACK INTO f1 VALUES (12, 'l', 12)",
    "SELECT COUNT(*) FROM f1",
]

P7 += [
    # ALTER TABLE rename / drop
    "CREATE TABLE al (id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c REAL, u INTEGER UNIQUE)",
    "CREATE INDEX al_b ON al (b)",
    "INSERT INTO al VALUES (1, 10, 'x', 1.5, 100), (2, 20, 'y', 2.5, 200), (3, 30, 'z', 3.5, 300)",
    "ALTER TABLE al DROP COLUMN c",
    "SELECT * FROM al ORDER BY id",
    "INSERT INTO al VALUES (4, 40, 'w', 400)",
    "INSERT INTO al VALUES (5, 50, 'v', 1.5, 500)",
    "SELECT * FROM al ORDER BY id",
    "ALTER TABLE al DROP COLUMN b",
    "ALTER TABLE al DROP COLUMN u",
    "ALTER TABLE al DROP COLUMN id",
    "ALTER TABLE al DROP COLUMN nosuch",
    "ALTER TABLE al ADD COLUMN c TEXT DEFAULT 'new'",
    "SELECT id, a, c FROM al ORDER BY id",
    "UPDATE al SET c = 'upd' WHERE id = 2",
    "SELECT id, a, c FROM al ORDER BY id",
    "ALTER TABLE al RENAME COLUMN a TO aa",
    "SELECT id, aa FROM al ORDER BY id",
    "SELECT a FROM al",
    "ALTER TABLE al RENAME COLUMN aa TO c",
    "ALTER TABLE al RENAME COLUMN nosuch TO q",
    "ALTER TABLE al RENAME TO al2",
    "SELECT COUNT(*) FROM al2",
    "SELECT COUNT(*) FROM al",
    "SELECT id FROM al2 WHERE b = 'x'",
    "SELECT id FROM al2 WHERE u = 300",
    "INSERT INTO al2 VALUES (6, 60, 'q', 300)",
    "ALTER TABLE al2 RENAME TO a",
    "ALTER TABLE al2 RENAME TO v1",
    "ALTER TABLE nosuch RENAME TO q",
    "CREATE TABLE al3 (x INTEGER, y INTEGER)",
    "INSERT INTO al3 VALUES (1, 2), (3, 4)",
    "ALTER TABLE al3 DROP COLUMN x",
    "SELECT * FROM al3",
    "ALTER TABLE al3 DROP COLUMN y",
    "ALTER TABLE al3 RENAME TO al4",
    "SELECT * FROM al4",
]

P7 += [
    # window frames and named windows
    "SELECT id, x, SUM(x) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, x, SUM(x) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, COUNT(x) OVER (ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, COUNT(*) OVER (ORDER BY id ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) FROM a ORDER BY id",
    "SELECT id, MAX(x) OVER (ORDER BY id ROWS BETWEEN 3 PRECEDING AND 1 PRECEDING) FROM a ORDER BY id",
    "SELECT id, MIN(x) OVER (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 3 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, AVG(x) OVER (ORDER BY id ROWS 2 PRECEDING) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (PARTITION BY x ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (ORDER BY x ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (ORDER BY x RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (ORDER BY x RANGE BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (ORDER BY x RANGE BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, COUNT(*) OVER (ORDER BY x DESC RANGE BETWEEN 2 PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, COUNT(*) OVER (ORDER BY x RANGE BETWEEN 2 PRECEDING AND 1 PRECEDING) FROM a ORDER BY id",
    "SELECT id, COUNT(*) OVER (ORDER BY x RANGE BETWEEN 1 FOLLOWING AND 2 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(id) OVER (ORDER BY x GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(id) OVER (ORDER BY x GROUPS BETWEEN CURRENT ROW AND 2 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(id) OVER (ORDER BY x GROUPS BETWEEN 2 PRECEDING AND 1 PRECEDING) FROM a ORDER BY id",
    "SELECT id, SUM(id) OVER (ORDER BY x GROUPS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, FIRST_VALUE(y) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, LAST_VALUE(y) OVER (ORDER BY id ROWS BETWEEN CURRENT ROW AND 2 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, LAST_VALUE(id) OVER (ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) FROM a ORDER BY id",
    "SELECT id, NTH_VALUE(id, 2) OVER (ORDER BY id) FROM a ORDER BY id",
    "SELECT id, NTH_VALUE(id, 2) OVER (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 3 FOLLOWING) FROM a ORDER BY id",
    "SELECT id, NTH_VALUE(id, 3) OVER (PARTITION BY x ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER w FROM a WINDOW w AS (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) ORDER BY id",
    "SELECT id, SUM(x) OVER w, COUNT(*) OVER w FROM a WINDOW w AS (PARTITION BY x ORDER BY id) ORDER BY id",
    "SELECT id, ROW_NUMBER() OVER w, RANK() OVER w2 FROM a WINDOW w AS (ORDER BY id), w2 AS (ORDER BY x) ORDER BY id",
    "SELECT id, SUM(id) OVER (w ORDER BY id) FROM a WINDOW w AS (PARTITION BY x) ORDER BY id",
    "SELECT id, SUM(id) OVER (w ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM a WINDOW w AS (ORDER BY id) ORDER BY id",
    "SELECT id, SUM(id) OVER w3 FROM a WINDOW w1 AS (PARTITION BY x), w3 AS (w1 ORDER BY id) ORDER BY id",
    "SELECT id, SUM(id) OVER nosuch FROM a",
    "SELECT id, SUM(id) OVER (w ORDER BY x) FROM a WINDOW w AS (ORDER BY id)",
    "SELECT id, SUM(id) OVER (ORDER BY x, id RANGE BETWEEN 1 PRECEDING AND CURRENT ROW) FROM a",
    "SELECT id, SUM(id) OVER (ORDER BY id ROWS BETWEEN -1 PRECEDING AND CURRENT ROW) FROM a",
    "SELECT id, SUM(id) OVER (ORDER BY id ROWS BETWEEN CURRENT ROW AND 1 PRECEDING) FROM a",
    "SELECT id, SUM(id) OVER (ORDER BY id ROWS BETWEEN UNBOUNDED FOLLOWING AND CURRENT ROW) FROM a",
    "SELECT id, ROW_NUMBER() OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, LAG(x) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (ORDER BY id ROWS BETWEEN ? PRECEDING AND CURRENT ROW) FROM a",
    "SELECT id, SUM(x) OVER (ORDER BY id ROWS BETWEEN 1+1 PRECEDING AND CURRENT ROW) FROM a ORDER BY id",
    "SELECT id, SUM(x) OVER (ORDER BY id ROWS BETWEEN 100 PRECEDING AND 100 FOLLOWING) FROM a ORDER BY id",
    "SELECT SUM(x) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM a WHERE id > 100",
]

P7 += [
    # window functions together with GROUP BY / aggregates
    "SELECT x, COUNT(*) AS n, RANK() OVER (ORDER BY COUNT(*) DESC, x) FROM a GROUP BY x ORDER BY x",
    "SELECT x, SUM(id), SUM(SUM(id)) OVER (ORDER BY x) FROM a GROUP BY x ORDER BY x",
    "SELECT x, COUNT(*), SUM(COUNT(*)) OVER () FROM a GROUP BY x ORDER BY x",
    "SELECT x, COUNT(*) * 100.0 / SUM(COUNT(*)) OVER () FROM a GROUP BY x ORDER BY x",
    "SELECT x, ROW_NUMBER() OVER (ORDER BY x) FROM a GROUP BY x ORDER BY x",
    "SELECT x, MAX(id), LAG(MAX(id)) OVER (ORDER BY x) FROM a GROUP BY x ORDER BY x",
    "SELECT x, MAX(id), MAX(id) - LAG(MAX(id)) OVER (ORDER BY x) AS d FROM a GROUP BY x ORDER BY x",
    "SELECT x % 2, COUNT(*), SUM(COUNT(*)) OVER (PARTITION BY x % 2 ORDER BY x) FROM a GROUP BY x ORDER BY x",
    "SELECT x, COUNT(*), DENSE_RANK() OVER (ORDER BY COUNT(*)) FROM a GROUP BY x HAVING COUNT(*) > 1 ORDER BY x",
    "SELECT x, SUM(id), AVG(SUM(id)) OVER (ORDER BY x ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM a GROUP BY x ORDER BY x",
    "SELECT x, COUNT(*), SUM(COUNT(*)) OVER w FROM a GROUP BY x WINDOW w AS (ORDER BY x) ORDER BY x",
    "SELECT y, COUNT(*) AS n, RANK() OVER (ORDER BY COUNT(*) DESC) AS r FROM a WHERE x > 2 GROUP BY y ORDER BY r, y",
    "SELECT x, COUNT(*), RANK() OVER (ORDER BY COUNT(*) DESC) AS r FROM a GROUP BY x ORDER BY r, x LIMIT 3",
    "SELECT COUNT(*), SUM(COUNT(*)) OVER () FROM a",
    "SELECT 1 AS k, COUNT(*) OVER () FROM a GROUP BY x ORDER BY x",
    "SELECT x, COUNT(*) FROM a GROUP BY x, RANK() OVER (ORDER BY x)",
    "SELECT d1.g, SUM(score), RANK() OVER (ORDER BY SUM(score) DESC) FROM d1 JOIN d2 USING (g) GROUP BY d1.g ORDER BY d1.g",
]

P7 += [
    # recursive CTEs
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 10) SELECT x FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 10) SELECT SUM(x), COUNT(*) FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT x FROM c LIMIT 7",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT x FROM c LIMIT 5 OFFSET 3",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c LIMIT 6) SELECT x FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 30) SELECT x FROM c WHERE x % 7 = 0",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION SELECT (x * 2) % 11 FROM c) SELECT x FROM c ORDER BY x",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION SELECT x FROM c) SELECT x FROM c",
    "WITH RECURSIVE c(n, f) AS (SELECT 1, 1 UNION ALL SELECT n + 1, f * (n + 1) FROM c WHERE n < 15) SELECT n, f FROM c ORDER BY n",
    "WITH RECURSIVE fib(a, b) AS (SELECT 0, 1 UNION ALL SELECT b, a + b FROM fib WHERE b < 200) SELECT a FROM fib ORDER BY a",
    "WITH RECURSIVE t(id, depth) AS (SELECT id, 0 FROM d1 WHERE id = 1 UNION ALL SELECT d1.id, t.depth + 1 FROM t JOIN d1 ON d1.g = t.id % 5 WHERE t.depth < 3) SELECT depth, COUNT(*) FROM t GROUP BY depth ORDER BY depth",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 5) SELECT a.id FROM a JOIN c ON a.id = c.x ORDER BY a.id",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 5), d(y) AS (SELECT x * 10 FROM c) SELECT y FROM d ORDER BY y",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4) SELECT x, (SELECT COUNT(*) FROM a WHERE a.id <= c.x) FROM c ORDER BY x",
    "WITH RECURSIVE s(n, txt) AS (SELECT 1, 'a' UNION ALL SELECT n + 1, txt || 'a' FROM s WHERE n < 5) SELECT n, txt FROM s ORDER BY n",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3) SELECT x FROM c UNION ALL SELECT x FROM c ORDER BY 1",
    "WITH RECURSIVE c AS (SELECT 1 AS x UNION ALL SELECT x + 1 FROM c WHERE x < 4) SELECT x FROM c ORDER BY x",
    "WITH RECURSIVE c(x) AS (SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT x + 2 FROM c WHERE x < 12) SELECT x FROM c ORDER BY x",
    "WITH RECURSIVE c(x) AS (SELECT 1 WHERE 0 UNION ALL SELECT x + 1 FROM c) SELECT COUNT(*) FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3) SELECT x, ROW_NUMBER() OVER (ORDER BY x DESC) FROM c ORDER BY x",
    "WITH RECURSIVE c(x) AS (SELECT c FROM c) SELECT * FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT 2) SELECT * FROM c ORDER BY x",
    "WITH c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3) SELECT x FROM c",
    "WITH RECURSIVE c(x, y) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3) SELECT * FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 5 ORDER BY x) SELECT x FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1, 2 FROM c WHERE x < 3) SELECT x FROM c",
    "INSERT INTO c SELECT 1",
    "CREATE VIEW rv AS WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4) SELECT x FROM c",
    "SELECT * FROM rv ORDER BY x",
    "SELECT COUNT(*) FROM rv r1 JOIN rv r2 ON r1.x < r2.x",
    "INSERT INTO c2 VALUES (1)",
    "CREATE TABLE c2 (x INTEGER)",
    "INSERT INTO c2 WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 6) SELECT x FROM c",
    "SELECT SUM(x), COUNT(*) FROM c2",
]

P7 += [
    "CREATE TABLE c3 (x INTEGER, y TEXT)",
    "INSERT INTO c3 WITH t AS (SELECT id, y FROM a WHERE id < 4) SELECT id, y FROM t",
    "INSERT INTO c3 SELECT s.id, s.y FROM (SELECT id, y FROM a WHERE id BETWEEN 10 AND 12) s",
    "CREATE VIEW cv AS SELECT id, y FROM a WHERE id > 38",
    "INSERT INTO c3 SELECT * FROM cv",
    "SELECT x, y FROM c3 ORDER BY x",
    "UPDATE c3 SET y = (WITH q AS (SELECT 'zz' AS v) SELECT v FROM q) WHERE x = 1",
    "SELECT x, y FROM c3 ORDER BY x LIMIT 3",
    "DELETE FROM c3 WHERE x IN (WITH q AS (SELECT 2 AS v UNION ALL SELECT 3) SELECT v FROM q)",
    "SELECT COUNT(*) FROM c3",
]

P7 += [
    # correlation through two or more levels
    "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x AND EXISTS (SELECT 1 FROM c WHERE c.k = a.x AND c.v > b.id % 3)) ORDER BY id",
    "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.id < 10 AND EXISTS (SELECT 1 FROM c WHERE c.k = a.x)) ORDER BY id",
    "SELECT id, (SELECT COUNT(*) FROM b WHERE b.id <= a.id AND (SELECT COUNT(*) FROM c WHERE c.k = a.x) > 1) FROM a WHERE id < 8 ORDER BY id",
    "SELECT id, (SELECT SUM((SELECT COUNT(*) FROM c WHERE c.k = a.x AND c.v = b.id % 4)) FROM b WHERE b.id < 6) FROM a WHERE id < 10 ORDER BY id",
    "SELECT id FROM a WHERE x IN (SELECT x FROM b WHERE b.id IN (SELECT id FROM d1 WHERE d1.g = a.x % 5)) ORDER BY id",
    "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE EXISTS (SELECT 1 FROM c WHERE EXISTS (SELECT 1 FROM d1 WHERE d1.g = a.x AND d1.id = b.id AND d1.g = c.k))) ORDER BY id",
    "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x AND (SELECT MAX(v) FROM c WHERE c.k = b.x AND c.v <= a.id % 5) IS NOT NULL) ORDER BY id",
    "SELECT d1.id FROM d1 WHERE d1.g > (SELECT AVG(g) FROM d2 WHERE d2.score > (SELECT MIN(score) FROM d2 d WHERE d.g = d1.g)) ORDER BY d1.id",
    "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE EXISTS (SELECT 1 FROM c WHERE c.k = nosuch.x))",
    "UPDATE d1 SET name = 'u' WHERE EXISTS (SELECT 1 FROM d2 WHERE d2.g = d1.g AND EXISTS (SELECT 1 FROM d3 WHERE d3.g = d1.g AND d3.g = d2.g))",
    "SELECT id, name FROM d1 ORDER BY id",
]


if __name__ == "__main__":
    stages = sys.argv[1:] or ["p3", "p4", "p5", "p6", "p7"]
    if "p3" in stages:
        stage_p3()
    if "p4" in stages:
        stage_p4()
    if "p5" in stages:
        stage_p5()
    if "p6" in stages:
        stage_p6()
    if "p7" in stages:
        stage_p7()
