//! A sentence of a check, with a code and the place it is about: ports
//! `core/finding.py`. [`crate::inspect`] turns it into data; everything else
//! sees the sentence alone.

use crate::CompileError;
use serde::Serialize;
use std::collections::BTreeSet;
use std::ops::Range;

macro_rules! codes {
    ($($(#[$doc:meta])* $code:ident,)*) => {
        /// What kind of problem it is. A program treats a code it doesn't know
        /// like `other`: later versions have more.
        ///
        /// `core/finding.py`'s `PROBLEM_CODES` is the one list for both engines.
        /// A test compares this one with it.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum Code {
            $($(#[$doc])* $code,)*
        }

        impl Code {
            pub const ALL: &[Code] = &[$(Code::$code,)*];
        }
    };
}

codes! {
    YamlSyntax,
    JsonSyntax,
    DuplicateKey,
    EmptyDocument,
    UnsupportedFormat,
    UnknownKey,
    RenamedKey,
    MisplacedKey,
    MissingKey,
    ConflictingKeys,
    WrongType,
    InvalidValue,
    InvalidName,
    DuplicateName,
    UnknownType,
    InvalidSchema,
    InvalidParams,
    UnknownTool,
    TemplateSyntax,
    CelSyntax,
    UnknownStatePath,
    BareInput,
    PromptReference,
    PromptFile,
    SecretReference,
    SecretNotAllowed,
    UnknownStep,
    BrokenRule,
    UndecidedRule,
    UnknownGroup,
    InvalidConfig,
    UseCycle,
    ChildDocument,
    AmbiguousPath,
    NotAllowed,
    NotReady,
    Deprecated,
    GenericName,
    LoopReference,
    SiblingReference,
    WholeStep,
    AsksAgain,
    NoEffect,
    NotAString,
    MissingMergeTemplate,
    ImageNotSent,
    HostSetting,
    #[default]
    Other,
}

/// What would put a problem right. [`crate::inspect`] makes an edit of the
/// text of it, or leaves it if there is no single clear one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Correction {
    /// The whole value, written as this instead.
    Replace(String),
    /// The key, written as this instead.
    Rename(String),
    StateName(StateName),
    /// The Mustache tag at these bytes lacks `input.`.
    BareInput(Range<usize>),
    /// These bytes of the value, written as this instead.
    Rewrite(Range<usize>, String),
    /// The tool of the step, written as `tool`, with `kind` as the first of its
    /// `params`.
    ToolOfAKind {
        tool: &'static str,
        kind: &'static str,
    },
}

/// `written` is where a name of the state should be. What it should be depends
/// on the whole document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StateName {
    pub written: String,
    /// The names an expression may start with; empty outside CEL.
    pub roots: BTreeSet<String>,
    /// What the loops around it bind.
    pub loop_names: BTreeSet<String>,
}

/// `path` is spelled the way the sentences spell one, `effects[0].then[1]`,
/// and empty for the document itself; `key` is the key of the mapping there
/// that the sentence is about.
#[derive(Debug, Clone, Default)]
pub(crate) struct Finding {
    pub message: String,
    pub code: Code,
    pub path: String,
    pub key: Option<String>,
    pub fix: Option<Correction>,
}

impl Finding {
    pub fn at(path: impl Into<String>, code: Code, message: String) -> Self {
        Finding {
            message,
            code,
            path: path.into(),
            ..Finding::default()
        }
    }

    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn with_fix(mut self, fix: Correction) -> Self {
        self.fix = Some(fix);
        self
    }
}

/// The sentences alone.
pub(crate) fn messages(findings: Vec<Finding>) -> Vec<String> {
    findings.into_iter().map(|found| found.message).collect()
}

/// What a [`CompileError`] says besides its sentence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Mistake {
    code: Code,
    /// The path of the step, or `None` until whoever knows it says so.
    path: Option<String>,
    /// The field inside of it, `params.url`.
    at: String,
    key: Option<String>,
    fix: Option<Correction>,
    /// The mistakes that the sentence puts together, each with its own place.
    /// Empty for one mistake.
    parts: Vec<CompileError>,
}

impl CompileError {
    /// A mistake in the step being compiled, *at* the field with this name
    /// (`params.url`), or in the step as a whole if that is empty.
    pub(crate) fn new(code: Code, at: impl Into<String>, message: String) -> Self {
        let mistake = Mistake {
            code,
            at: at.into(),
            ..Mistake::default()
        };
        CompileError(message, Box::new(mistake))
    }

    /// One with no place in the document.
    pub(crate) fn other(message: String) -> Self {
        Self::new(Code::Other, "", message)
    }

    pub(crate) fn with_key(mut self, key: impl Into<String>) -> Self {
        self.1.key = Some(key.into());
        self
    }

    pub(crate) fn with_fix(mut self, fix: Correction) -> Self {
        self.1.fix = Some(fix);
        self
    }

    pub(crate) fn with_parts(mut self, parts: Vec<CompileError>) -> Self {
        self.1.parts = parts;
        self
    }

    /// It is about the step (or the field) at *path*, unless it says where it
    /// is itself.
    pub(crate) fn in_step(mut self, path: &str) -> Self {
        self.1.path.get_or_insert_with(|| path.to_string());
        for part in &mut self.1.parts {
            part.1.path.get_or_insert_with(|| path.to_string());
        }
        self
    }

    /// It is about the field *at* of a step, unless it names one itself.
    pub(crate) fn in_field(mut self, at: &str) -> Self {
        if self.1.path.is_none() && self.1.at.is_empty() {
            self.1.at = at.to_string();
        }
        self
    }

    /// One for each place that something is wrong at.
    pub(crate) fn into_findings(mut self) -> Vec<Finding> {
        let parts = std::mem::take(&mut self.1.parts);
        if parts.is_empty() {
            return vec![self.into_finding()];
        }
        parts.into_iter().map(CompileError::into_finding).collect()
    }

    pub(crate) fn into_finding(self) -> Finding {
        let CompileError(message, mistake) = self;
        let path = mistake.path.unwrap_or_default();
        let separator = match (path.is_empty(), mistake.at.chars().next()) {
            (false, Some(first)) if first != '[' => ".",
            _ => "",
        };
        Finding {
            message,
            code: mistake.code,
            path: format!("{path}{separator}{}", mistake.at),
            key: mistake.key,
            fix: mistake.fix,
        }
    }
}
