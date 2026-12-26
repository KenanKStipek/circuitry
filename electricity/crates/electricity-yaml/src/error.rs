//! The error type [`YamlError`] every composer function in this crate
//! returns, and the position it carries.

use std::fmt;

/// A 0-indexed `(line, column)` position, in PyYAML's own `Mark`
/// convention (`mark.line`/`mark.column`, both 0-indexed; PyYAML only adds
/// 1 when it *displays* a mark). Converting a `saphyr_parser::Marker`
/// (1-indexed line, 0-indexed column) to this type is `(line() - 1,
/// col())`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub line: usize,
    pub column: usize,
}

impl From<saphyr_parser::Marker> for Mark {
    fn from(marker: saphyr_parser::Marker) -> Self {
        Mark {
            line: marker.line().saturating_sub(1),
            column: marker.col(),
        }
    }
}

/// Why loading a YAML document failed.
///
/// [`YamlError::DuplicateKey`] is Circuitry's own check and carries the
/// exact message `core/yaml_load.py` produces. Every other variant
/// reproduces a PyYAML/third-party failure: same place (a [`Mark`]), a
/// non-empty message, not necessarily the same words (DESIGN.md §1, §12).
#[derive(Debug, Clone, PartialEq)]
pub enum YamlError {
    /// A scan/parse-level failure from `saphyr-parser` itself (bad
    /// syntax, an unknown anchor, ...).
    Scan { message: String, mark: Mark },
    /// More than one YAML document in the stream — `safe_load` only
    /// accepts one.
    MultipleDocuments { mark: Mark },
    /// The same mapping defines one key twice (`core/yaml_load.py`'s
    /// `DuplicateKeyError`, word for word). `<<:` is exempt.
    /// `mark` is the second one's.
    DuplicateKey { message: String, mark: Mark },
    /// A resolved tag (explicit or the `=`/`<<` scalar text standing
    /// alone as a value) has no constructor — matches `SafeLoader` having
    /// none either, including `!!set`/`!!omap`/`!!pairs` and any unknown
    /// tag, none of which `Value` can represent (DESIGN.md §3.2: "anything
    /// PyYAML accepts that it cannot represent becomes a documented
    /// known-divergence case").
    UnresolvableTag { tag: String, mark: Mark },
    /// An explicit `!!int`/`!!float`/`!!bool`/`!!timestamp`/`!!binary` tag
    /// whose scalar text doesn't parse under that type's constructor.
    InvalidScalar { type_name: &'static str, mark: Mark },
    /// A `!!timestamp` scalar whose matched digits describe a calendar
    /// date/time CPython's own `datetime.date`/`datetime.time`
    /// constructors reject (`scalar::TimestampFailure::Invalid`'s own
    /// doc comment) -- *message* is CPython's own `ValueError` text,
    /// unchanged. `validate_yaml` (issue #521) is the only caller
    /// that re-raises this one rather than returning it as an ordinary
    /// parse error, matching `core/yaml_load.py::load_yaml`, which lets
    /// this exact `ValueError` escape uncaught.
    InvalidTimestampValue { message: String, mark: Mark },
    /// A mapping key that YAML/Python can't hash (a list or a mapping
    /// used as a key) — PyYAML's `SafeConstructor.construct_mapping`
    /// raises `found unhashable key`.
    UnhashableKey { mark: Mark },
    /// `<<:`'s value is not a mapping, nor a sequence of mappings.
    InvalidMerge { mark: Mark },
    /// The document's containers nest deeper than `crate::MAX_DEPTH` --
    /// its own, distinct error (never a scanner/parser/composer one,
    /// and never a stack overflow): see `MAX_DEPTH`'s doc comment.
    NestingTooDeep { mark: Mark },
    /// Expanding an alias (`*x`) would clone more nodes, in total, than
    /// `crate::MAX_NODES` allows -- checked, and the clone refused,
    /// *before* it happens: see `MAX_NODES`'s doc comment.
    AliasExpansionTooLarge { mark: Mark },
}

impl YamlError {
    /// Every document-load site's own text for *self* -- this
    /// `Display` impl's own location-suffixed text, except for
    /// [`YamlError::InvalidTimestampValue`] (issue #528's own comment):
    /// `core/yaml_load.py::load_yaml` lets a calendar-invalid timestamp's
    /// bare Python `ValueError` escape uncaught, with no location and no
    /// enclosing wrapper a caller might otherwise add around an ordinary
    /// parse error -- this is the one `YamlError` every caller (`cof`'s
    /// own load sites included, via this one shared method rather than
    /// each repeating the match) must report with its own `message`
    /// alone.
    pub fn cof_message(&self) -> String {
        match self {
            YamlError::InvalidTimestampValue { message, .. } => message.clone(),
            other => other.to_string(),
        }
    }

    /// Where the error is, for every error: [`Self::mark`], and for a
    /// duplicate key the second of the two.
    pub fn place(&self) -> Mark {
        match self {
            YamlError::DuplicateKey { mark, .. } => *mark,
            other => other.mark().expect("every other error has a mark"),
        }
    }

    /// The position this error occurred at, when it has one meaningful to
    /// compare against PyYAML's own (`DuplicateKey` carries its two marks
    /// inside the message itself instead).
    pub fn mark(&self) -> Option<Mark> {
        match self {
            YamlError::Scan { mark, .. }
            | YamlError::MultipleDocuments { mark }
            | YamlError::UnresolvableTag { mark, .. }
            | YamlError::InvalidScalar { mark, .. }
            | YamlError::InvalidTimestampValue { mark, .. }
            | YamlError::UnhashableKey { mark }
            | YamlError::InvalidMerge { mark }
            | YamlError::NestingTooDeep { mark }
            | YamlError::AliasExpansionTooLarge { mark } => Some(*mark),
            YamlError::DuplicateKey { .. } => None,
        }
    }
}

impl fmt::Display for YamlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `Mark` is 0-indexed throughout (PyYAML's own `Mark` convention);
        // displaying it 1-indexes both fields, matching PyYAML's own
        // `Mark.__str__` and the `DuplicateKey` message above.
        match self {
            YamlError::Scan { message, mark } => {
                write!(
                    f,
                    "{message} at line {}, column {}",
                    mark.line + 1,
                    mark.column + 1
                )
            }
            YamlError::MultipleDocuments { mark } => write!(
                f,
                "expected a single document in the stream at line {}, column {}",
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::DuplicateKey { message, .. } => write!(f, "{message}"),
            YamlError::UnresolvableTag { tag, mark } => write!(
                f,
                "could not determine a constructor for the tag {tag:?} at line {}, column {}",
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::InvalidScalar { type_name, mark } => write!(
                f,
                "invalid {type_name} scalar at line {}, column {}",
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::InvalidTimestampValue { message, mark } => write!(
                f,
                "{message} at line {}, column {}",
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::UnhashableKey { mark } => write!(
                f,
                "found unhashable key at line {}, column {}",
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::InvalidMerge { mark } => write!(
                f,
                "expected a mapping or list of mappings for merging at line {}, column {}",
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::NestingTooDeep { mark } => write!(
                f,
                "document nesting exceeds the maximum depth ({}) at line {}, column {}",
                crate::MAX_DEPTH,
                mark.line + 1,
                mark.column + 1
            ),
            YamlError::AliasExpansionTooLarge { mark } => write!(
                f,
                "alias expansion exceeds the maximum number of constructed nodes ({}) at line {}, column {}",
                crate::MAX_NODES,
                mark.line + 1,
                mark.column + 1
            ),
        }
    }
}

impl std::error::Error for YamlError {}
