"""How a statement is read: where its values are, whether it is one, and what it
begins with. For the rest see ``test_sql.py`` and ``test_sql_kinds.py``."""

from __future__ import annotations

import random
import re

import pytest

from circuitry.plugins.sql import KINDS
from circuitry.plugins.sql.statement import Name, code_alone, read

POSTGRES, SQLITE, DUCKDB, MYSQL, MSSQL, CLICKHOUSE = (
    KINDS[name].dialect for name in ("postgres", "sqlite", "duckdb", "mysql", "mssql", "clickhouse")
)
DIALECTS = {name: kind.dialect for name, kind in KINDS.items()}


def names(sql: str, dialect: object = POSTGRES, **values: object) -> list[str]:
    parts = read(sql, dialect, values or {"a": 1, "b": 2}).parts  # type: ignore[arg-type]
    return [part.name for part in parts if isinstance(part, Name)]


@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_a_name_becomes_what_the_driver_takes(dialect: object) -> None:
    statement = read("SELECT %(a)s, %(b)s WHERE x LIKE %(a)s", dialect, {"a": 1, "b": 2})  # type: ignore[arg-type]
    assert statement.text(lambda name: f"<{name}>") == "SELECT <a>, <b> WHERE x LIKE <a>"
    assert statement.names == ("a", "b")


@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_a_percent_sign_is_one_and_two_are_one_beside_values(dialect: object) -> None:
    def text(sql: str, values: dict[str, int] | None) -> str:
        return read(sql, dialect, values).text(lambda name: f"<{name}>")  # type: ignore[arg-type]

    assert text("SELECT 7 % 3, 'a%', '%s'", None) == "SELECT 7 % 3, 'a%', '%s'"
    assert text("SELECT 7 %% 3, 'a%%'", None) == "SELECT 7 %% 3, 'a%%'"
    assert text("SELECT 7 %% 3, 'a%%', 'b%', %(a)s", {"a": 1}) == "SELECT 7 % 3, 'a%', 'b%', <a>"
    assert text("SELECT '%%(a)s', 1 %%(a)", {}) == "SELECT '%(a)s', 1 %(a)"


def test_a_name_without_a_value_is_named() -> None:
    for values in ({"day": 1}, {}, None):
        with pytest.raises(ValueError, match=r"no value for %\(due\)s in `params`"):
            read("SELECT %(due)s", POSTGRES, values)


def test_a_name_without_its_s_is_a_slip_where_there_is_such_a_value() -> None:
    with pytest.raises(ValueError, match=r"write %\(day\)s for the value of 'day'"):
        read("SELECT * FROM o WHERE due < %(day)", POSTGRES, {"day": 1})
    assert names("SELECT 7 %(x)", POSTGRES) == []


@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_a_value_in_quotes_is_an_error_that_says_what_to_write(dialect: object) -> None:
    with pytest.raises(ValueError, match=r'`LIKE %\(q\)s`, with `q: "%\.\.\.%"` in `params`'):
        read("SELECT * FROM o WHERE a LIKE '%(q)s%'", dialect, {"q": 1})  # type: ignore[arg-type]
    with pytest.raises(ValueError, match=r"Take the quotes away\.$"):
        read("SELECT * FROM o WHERE a = '%(q)s'", dialect, {"q": 1})  # type: ignore[arg-type]
    # Nor can it be the name of a table.
    quote = "`" if "`" in dialect.name_quotes else '"'  # type: ignore[attr-defined]
    with pytest.raises(ValueError, match="write the name out"):
        read(f"SELECT * FROM {quote}%(t)s{quote}", dialect, {"t": 1})  # type: ignore[arg-type]


@pytest.mark.parametrize(
    ("dialect", "sql"),
    [
        (POSTGRES, "SELECT %(a)s -- it's %(nothing)s\n, %(b)s"),
        (POSTGRES, "SELECT %(a)s /* it's /* in */ %(nothing)s */, %(b)s"),
        (POSTGRES, r"SELECT %(a)s, 'a\', %(b)s, '\'"),
        (POSTGRES, r"SELECT %(a)s, E'it\'s', %(b)s"),
        (POSTGRES, r"SELECT %(a)s, e'\\', %(b)s, name'\', '"),
        (POSTGRES, "SELECT %(a)s, $$it's$$, $t$ $$ ' $t$, %(b)s"),
        (POSTGRES, "SELECT %(a)s, a$$ , b$$, $€$ ' $€$, %(b)s"),
        (POSTGRES, 'SELECT %(a)s, "it\'s", "a""\'b", %(b)s, a[1]'),
        (DUCKDB, "SELECT %(a)s, $$it's$$, E'\\'', `it's`, %(b)s"),
        (SQLITE, "SELECT %(a)s, [it's], `it's`, \"it's\", %(b)s /* /* */"),
        (MYSQL, r"""SELECT %(a)s, 'it\'s', "it's", `it's`, "\"", %(b)s"""),
        (MYSQL, "SELECT %(a)s # it's\n, 5--%(b)s"),
        (MYSQL, "SELECT %(a)s --\x01it's\n, %(b)s --"),
        (MYSQL, "SELECT %(a)s /*+ it's */, %(b)s -- it's\r\n"),
        (MYSQL, "SELECT %(a)s /* /* it's */, %(b)s"),
        (MSSQL, "SELECT %(a)s, [it's ]]'], #t.a, %(b)s"),
        (CLICKHOUSE, r"SELECT %(a)s, 'it\'s', `it\`'s`, [1, 2], $x$it's$x$, %(b)s"),
    ],
)
def test_what_is_quoted_or_a_comment_in_each_dialect(dialect: object, sql: str) -> None:
    """Read in any other way, a quote would go on to the next one, and a name
    would be missed, or found where it is only text."""
    assert names(sql, dialect) == ["a", "b"]
    statement = read(sql, dialect, {"a": 1, "b": 2})  # type: ignore[arg-type]
    assert statement.text(lambda name: f"%({name})s") == sql


#: What a random text is made of: each sign that means something somewhere.
PIECES = (
    "'", '"', "`", "[", "]", "$$", "$a$", "$", "\\", "--", "-- ", "#", "/*", "*/", "/*!", "%", "%%",
    "%s", "%(", ")", "%(a)", ";", "\n", " ", "E", "e", "x", "7", "ü", "COMMIT", "SELECT", "(",
    "\r", "\r\n", "\xa0", "\x01",
)  # fmt: skip


def _is_refused(sql: str, dialect: object) -> bool:
    """Whether it has what databases read in more than one way."""
    try:
        code_alone(sql, dialect)  # type: ignore[arg-type]
    except ValueError:
        return True
    return False


@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_a_text_without_names_comes_back_as_it_was(dialect: object) -> None:
    dice = random.Random(1327)
    for _ in range(5000):
        sql = "".join(dice.choice(PIECES) for _ in range(dice.randint(1, 25)))
        if "%(a)s" in sql or _is_refused(sql, dialect):
            continue
        for statement in (read(sql, dialect, None), code_alone(sql, dialect)):  # type: ignore[arg-type]
            assert statement.text(str) == sql
            assert len(statement.parts) <= 1
        folded = read(sql, dialect, {"b": 1}).text(str)  # type: ignore[arg-type]
        assert folded == re.sub("%%", "%", sql)


@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_a_name_in_a_random_text_is_found_or_refused_or_in_a_comment(dialect: object) -> None:
    dice = random.Random(7)
    found = 0
    for _ in range(5000):
        pieces = [dice.choice(PIECES) for _ in range(dice.randint(0, 12))]
        before = "".join(pieces[: len(pieces) // 2])
        sql = f"{before} %(v)s {''.join(pieces[len(pieces) // 2 :])}"
        try:
            statement = read(sql, dialect, {"v": 1})  # type: ignore[arg-type]
        except ValueError:
            continue
        text = statement.text(lambda _: "\0")
        assert text == sql.replace("%%", "%").replace("%(v)s", "\0") or "%(v)s" in text
        found += text.count("\0")
    assert found > 1000


@pytest.mark.parametrize(
    ("sql", "is_several"),
    [
        ("SELECT 1", False),
        ("SELECT 1;", False),
        ("SELECT 1 ; ; -- and that's it; really\n", False),
        ("SELECT ';' AS a, \";\" AS b", False),
        ("SELECT 1; COMMIT", True),
        ("SELECT 1;/**/DROP TABLE a", True),
        (
            "CREATE TRIGGER t AFTER INSERT ON o BEGIN UPDATE o SET a = 1; UPDATE o SET b = 2; END",
            False,
        ),
        ("CREATE TABLE a (b INT); BEGIN; DROP TABLE c", True),
    ],
)
@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_whether_it_is_one_statement(dialect: object, sql: str, is_several: bool) -> None:
    assert read(sql, dialect, None).is_several is is_several  # type: ignore[arg-type]
    assert code_alone(sql, dialect).is_several is is_several  # type: ignore[arg-type]


@pytest.mark.parametrize("dialect", DIALECTS.values(), ids=DIALECTS)
def test_what_databases_read_in_more_than_one_way_is_refused(dialect: object) -> None:
    for read_it in (lambda sql: read(sql, dialect, {}), lambda sql: code_alone(sql, dialect)):  # type: ignore[arg-type]
        for sql in ("-- x\r SELECT 1", "SELECT 1 -- x\r", "SELECT 1 -- x\r\r\n"):
            with pytest.raises(ValueError, match="a carriage return in a comment"):
                read_it(sql)
        with pytest.raises(ValueError, match="NUL"):
            read_it("SELECT 1 \0$$;DROP TABLE hole")
        assert read_it("SELECT 1 -- x\r\n\r, 2").words == "SELECT 1 , 2"


def test_a_comment_that_only_some_servers_run_is_refused() -> None:
    """Here a 8.4 would skip up to the first ``*/``, and then write the file."""
    for sql in (
        "SELECT 1 /*!99999 ' */ INTO OUTFILE '/tmp/a' -- '", "/*!50000 COMMIT */", "/*M!100100 COMMIT */",
    ):  # fmt: skip
        with pytest.raises(ValueError, match="run by one version of the server"):
            read(sql, MYSQL, None)
        assert read(sql, POSTGRES, None)


#: What a text is made of for DuckDB's own parser: whole statements, and all that
#: could hide one from this tool.
STATEMENTS = (
    "SELECT 1", "SELECT 'a'", "FROM t", "COMMIT", "DROP TABLE t", "COPY t TO 'x'", "WITH x AS (SELECT 1)", "EXPLAIN",
    "ANALYZE", "'", "''", "\\'", "E'", "$$", "$a$", "$1", "$", "/*", "*/", "--", "-- ", "#", '"', '""', "`", "`", "(", ")", ";",
    ";", " ", "\n", "\r", "\t", "\x0b", "\x0c", "\x85", "\xa0", "a", "b$", "1", ",", "||", "é", "\0",
)  # fmt: skip


def test_duckdbs_own_parser_takes_no_question_for_anything_else() -> None:
    duckdb = pytest.importorskip("duckdb")
    kind = KINDS["duckdb"]
    dice, looked_at = random.Random(41), 0
    # A name in backticks is new in version 2. Before, it was an error when it ran, and
    # what the library finds in the text is looked at then, too.
    has_backticks = not duckdb.__version__.startswith(("0.", "1."))
    for _ in range(20_000):
        sql = "".join(dice.choice(STATEMENTS) for _ in range(dice.randint(2, 12)))
        sql = dice.choice(("SELECT 1 ", "-- x", "/* x ", "", "")) + sql
        sql += dice.choice(("; COMMIT", "\nSELECT 1", "*/", "'", "$$", "\nSELECT 1 */", "", ""))
        if "`" in sql and not has_backticks:
            continue
        try:
            statement = code_alone(sql, kind.dialect)
        except ValueError:
            continue
        if kind.refusal(statement, "query", read_only=True) is not None:
            continue
        try:
            found = [one.type.name for one in duckdb.extract_statements(sql)]
        except duckdb.Error:
            continue
        looked_at += 1
        assert found in (["SELECT"], ["EXPLAIN"]), sql
    assert looked_at > 300


def test_a_text_in_dollars_is_one_only_where_it_is_one() -> None:
    sql = "SELECT $$a; b$$"
    assert not read(sql, POSTGRES, None).is_several
    assert read(sql, MSSQL, None).is_several


@pytest.mark.parametrize("sign", ["\u180e", "\u200b", "\u200c", "\u200d", "\u2060", "\ufeff"])
def test_a_sign_that_nobody_sees_is_a_space_between_words(sign: str) -> None:
    """SQLite and DuckDB skip some of them. What is sent stays as it is."""
    sql = f"{sign}EXPLAIN{sign}ANALYZE SELECT 'a{sign}b'"
    statement = read(sql, SQLITE, None)
    assert statement.words == "EXPLAIN ANALYZE SELECT ''"
    assert statement.text(str) == sql


@pytest.mark.parametrize(
    "sql",
    ["commit", "  \n commit", "/* a /* b */ c */ Commit", "-- select\ncommit", "((COMMIT"],
)
def test_what_it_begins_with(sql: str) -> None:
    assert read(sql, POSTGRES, None).words == "COMMIT"
