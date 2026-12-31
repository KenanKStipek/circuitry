//! What `cof` still evaluates with a warning is an error here already, as the
//! reference says ("What is a number, what is a text",
//! `docs/orchestration-reference.md`; #1185, #1232, #1237, #1268). `cof` has
//! another answer to each, so the golden corpus can't hold them.

use electricity_cel::evaluate_value;
use electricity_value::{Dict, Value};

/// What is an error, and what the reference says to write instead.
const ROWS: &[(&str, &str)] = &[
    ("int(state.b)", "(state.b ? 1 : 0)"),
    ("state.b * 2", "(state.b ? 1 : 0) * 2"),
    ("state.s.all(c, c == 'a')", "state.s.matches('^a*$')"),
    ("state.s.exists(c, c == 'a')", "state.s.contains('a')"),
    ("state.s.exists_one(c, c == 'a')", "state.s.contains('a')"),
    ("state.s.filter(c, c == 'a')", "state.s.contains('a')"),
    ("state.s.map(c, c)", "state.s"),
    ("int(' 12')", "int('12')"),
    ("double('1_000.5')", "double('1000.5')"),
    ("int('0x1f')", "int('31')"),
    ("uint('0x1f')", "uint('31')"),
    ("int('\u{663}')", "int('3')"),
    ("double('\u{663}')", "double('3')"),
    ("int(b'12')", "int(string(b'12'))"),
    ("uint(b'12')", "uint(string(b'12'))"),
    ("double(b'12')", "double(string(b'12'))"),
    ("bool(b'1')", "bool(string(b'1'))"),
    ("0.5 + 1", "0.5 + 1.0"),
    ("3.5 - 1", "3.5 - double(1)"),
    ("0.5 * 3", "0.5 * double(state.n)"),
    ("1 + 1u", "1 + int(1u)"),
    ("7 / 2u", "7 / int(2u)"),
    ("bool(1)", "state.n != 0"),
    ("bool(0.5)", "0.5 != 0.0"),
    ("bool('2')", "bool('1')"),
    ("bool(null)", "null == null ? false : bool(null)"),
    ("int(null)", "null == null ? 0 : int(null)"),
    ("uint(null)", "null == null ? 0u : uint(null)"),
    ("double(null)", "null == null ? 0.0 : double(null)"),
    ("string(1, 2)", "string(1)"),
    ("int('12', 8)", "int('12')"),
    ("timestamp(2026, 1, 2)", "timestamp('2026-01-02T00:00:00Z')"),
    ("state.n.string()", "string(state.n)"),
    ("'12'.int()", "int('12')"),
    (
        "duration('90s') * 2",
        "duration(string(duration('90s').getSeconds() * 2) + 's')",
    ),
    ("0.5 * duration('90s')", "duration('45s')"),
    ("duration('90s') / 2", "duration('45s')"),
    ("duration('90s') % duration('60s')", "duration('30s')"),
    ("-duration('90s')", "duration('0s') - duration('90s')"),
    ("'%5d' % 1", "'a text ' + string(1)"),
    (
        "timestamp('2026-01-02')",
        "timestamp('2026-01-02' + 'T00:00:00Z')",
    ),
    (
        "timestamp('2026-01-02T03:04:05')",
        "timestamp('2026-01-02T03:04:05Z')",
    ),
    ("uint(timestamp(5))", "uint(int(timestamp(5)))"),
    ("duration('1d')", "duration('24h')"),
    ("duration(90)", "duration(string(90) + 's')"),
    ("duration('2562048h')", "duration('2562047h')"),
    ("['a', ''].filter(i, i)", "['a', ''].filter(i, i != '')"),
    ("[0, 1].filter(i, i)", "[0, 1].filter(i, i != 0)"),
    (
        "['a', null].exists_one(i, i)",
        "['a', null].exists_one(i, i != null)",
    ),
    ("getDate(timestamp(5))", "timestamp(5).getDate()"),
    ("getSeconds(duration('5s'))", "duration('5s').getSeconds()"),
    ("contains(state.s, 'a')", "state.s.contains('a')"),
    ("startsWith(state.s, 'a')", "state.s.startsWith('a')"),
    ("['a'].contains('a')", "'a' in ['a']"),
    ("[2, 1].min()", "[2, 1].filter(a, [2, 1].all(b, a <= b))[0]"),
    ("list([1])", "[1]"),
    ("map({'a': 1})", "{'a': 1}"),
];

#[test]
fn what_only_cof_answers_is_an_error_and_what_to_write_instead_is_not() {
    let mut state = Dict::new();
    state.insert(Value::Str("b".into()), Value::Bool(true));
    state.insert(Value::Str("n".into()), Value::from(3_i64));
    state.insert(Value::Str("s".into()), Value::Str("abc".into()));
    let state = Value::Dict(state);
    let wrong: Vec<String> = ROWS
        .iter()
        .flat_map(|(error, instead)| {
            let answer = evaluate_value(error, &state, true).ok();
            let failure = evaluate_value(instead, &state, true).err();
            [
                answer.map(|value| format!("{error} gives {value:?}")),
                failure.map(|failure| format!("{instead}: {failure}")),
            ]
        })
        .flatten()
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
