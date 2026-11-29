-- run:  rdb demo.db < examples/demo.sql
CREATE TABLE dept (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE emp  (id INTEGER PRIMARY KEY, name TEXT, dept_id INTEGER, salary INTEGER);
CREATE INDEX emp_dept ON emp (dept_id);
INSERT INTO dept VALUES (1, 'engineering'), (2, 'operations'), (3, 'hr');
INSERT INTO emp VALUES (1,'ann',1,120),(2,'bob',1,95),(3,'cy',2,70),(4,'di',2,88),(5,'ed',3,60);

-- joins, grouping, subqueries
SELECT d.name, COUNT(*) AS people, AVG(e.salary) AS avg_salary
FROM emp e JOIN dept d ON e.dept_id = d.id GROUP BY d.name ORDER BY people DESC, d.name;
SELECT name FROM emp WHERE salary > (SELECT AVG(salary) FROM emp) ORDER BY name;

-- transactions: a rolled-back change leaves no trace
BEGIN;
DELETE FROM emp WHERE dept_id = 2;
SELECT COUNT(*) AS inside_txn FROM emp;
ROLLBACK;
SELECT COUNT(*) AS after_rollback FROM emp;

-- constraints are enforced
INSERT INTO dept VALUES (4, 'hr');

-- the optimizer picks access paths from statistics
ANALYZE;
EXPLAIN SELECT name FROM emp WHERE dept_id = 2;
EXPLAIN SELECT e.name FROM emp e JOIN dept d ON e.dept_id = d.id WHERE d.name = 'hr';

-- integrity of every page, tree and index
PRAGMA integrity_check;
