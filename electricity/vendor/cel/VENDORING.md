# Vendoring notes

This is a vendored copy of [`cel` 0.15.0](https://crates.io/crates/cel)
(upstream: https://github.com/cel-rust/cel-rust), MIT licensed (`LICENSE`).
electricity's workspace `Cargo.toml` resolves ordinary `cel = "0.15"`
dependencies to this copy via `[patch.crates-io]`; nothing outside this
directory needs to know it isn't the published crate.

## What changed and why

`cel::objects::Map` (the public `Value::Map` variant's own storage) and the
evaluator's own internal map representation,
`common::types::map::DefaultMap`, were both backed by a plain
`std::collections::HashMap`. A CEL map's own keys therefore had no
authored order on electricity, only on `cof run` (Python's `dict` is
insertion-ordered) — issue #723.

Both are now backed by `indexmap::IndexMap` instead, so a map literal
keeps its source order, a map read from `state` keeps `state`'s own
order (nested inside a list/map, or chosen by a ternary, included), all
the way through a round trip via `Context::add_variable_from_value` and
back out through `Program::execute`. `IndexMap`'s own `PartialEq` stays
order-insensitive (two maps compare equal regardless of order, the same
contract `HashMap` had), so CEL's `==`/`in` are unchanged.

Touched: `src/objects.rs`, `src/common/types/map.rs`, `Cargo.toml` (added
an `indexmap` dependency).

### Field selection reports the field's own name

`left.field` failing because `left` has no field access of any kind (a
non-container, or a container with no string key -- a list, say) used to
report the generic `NoSuchOverload` error, which carries the operand
types' names but not the field name itself (issue #629). A new variant,
`ExecutionError::UnsupportedFieldSelect(field, target_type_name)`, carries
the field's own name plus the target's type name only (never the target's
own value); `objects.rs`'s `select_field`/`index_into` raise it instead of
`NoSuchOverload` for this one case, and `src/lib.rs` declares the variant
and its constructor.

### `list + <non-list>` fails instead of appending

`DefaultList`'s `Adder` (`common/types/list.rs`) accepted any
[`Iterable`] on the right of `+`, so `[1] + {'a': 2}` appended the map's
iterated keys. A map is the only other iterable type here, and it isn't a
`list`; the CEL spec only defines `+` between two lists (issue #783). `add` now requires the right-hand side to downcast to
`DefaultList` too, raising the usual `UnsupportedBinaryOperator` error
otherwise, same as every other `Adder` in this crate already does for a
mismatched type.

### Nesting-depth bookkeeping for a consumer that counts from the AST

Three constructs leave no trace of their own true nesting depth in the
parsed tree: a grouping parenthesis (`(((1)))` parses to exactly the
same tree as `1`), a prefix `!`/`-` run (collapsed to one or two AST
nodes by parity, regardless of the run's own length), and a macro's own
target/arguments (woven into synthesized accumulator-loop boilerplate a
consumer would otherwise have to walk, counting its own incidental
depth instead of the argument's own). `common/ast/mod.rs`'s
`SourceInfo` gained two side tables the parser's own visitor populates
while it already has the information a later consumer would otherwise
have lost: `nesting_override`/`add_nesting_override` (a grouping
parenthesis, in `parser/parser.rs`'s `visit_Nested`; a prefix run's own
full length, in `visit_LogicalNot`/`visit_Negate`; a single leading `-`
that didn't merge into an adjacent numeric literal the way cof's own
lexer would, via a new `record_unmerged_sign` helper called from
`visit_Int`/`visit_Double`) and `macro_body_ids`/`set_macro_body_ids` (a
macro's own original target and argument ids, keyed by its expansion's
own result id, set once, generically, in `parser/macros.rs`'s
`Macro::expand` -- every macro's single call site, built-in or custom).
Neither table is read anywhere in this crate: `electricity-cel`'s own
`nesting.rs` is the one consumer, matching `core/cel_eval.py`'s own
depth count exactly for every construct (issue #778).

Touched: `common/ast/mod.rs`, `parser/parser.rs`, `parser/macros.rs`.

### Two `!` or two `-` stay two

The parser's visitor dropped every even run of `!` and of `-`, so `!!'a'`
was `'a'` and not the error that `!'a'` is (issue #1237). Of an even run two
stay in the tree now, of an odd one one. `pratt_parser.rs`, which nothing here
uses, still drops them.

Touched: `parser/parser.rs`.

### A type stays a type in a `Value`

A type value (`type(x)`, `int`) became `Value::String` with the type's name, so
`type(1) == 'int'` was true for everything that works on a `Value` (issue
#1237). It is a `Value::Opaque` with the `CelType` in it now, and becomes that
type value again on the way back.

Touched: `common/types/type_val.rs`, `objects.rs`.

### `int()` and `uint()` say which number they have no place for

`int_from_double` and `uint_from_double` said `integer overflow`. They name
their limits and the number instead, in the words of `core/cel_eval.py`
(issue #1336).

Touched: `src/common/types/int.rs`, `src/common/types/uint.rs`.

## Keeping this in sync

If `cel` publishes a new version electricity wants, re-vendor by copying
the new version's source over this directory (preserving this file,
`LICENSE`, and the `indexmap` dependency) and re-applying the same
source changes against the new version's `objects.rs`/
`common/types/map.rs`/`src/lib.rs`/`common/types/list.rs`/`common/types/type_val.rs`/
`common/types/int.rs`/`common/types/uint.rs`/
`common/ast/mod.rs`/`parser/parser.rs`/`parser/macros.rs`.
