//! A sentence of a check, and where the check was when it found it.

/// `path` is spelled the way the sentences spell one, `effects[0].then[1]`,
/// and empty for the document itself; `key` is the key of the mapping there
/// that the sentence is about.
#[derive(Debug, Clone, Default)]
pub(crate) struct Finding {
    pub message: String,
    pub path: String,
    pub key: Option<String>,
}

impl Finding {
    pub fn at(path: impl Into<String>, message: String) -> Self {
        Finding {
            message,
            path: path.into(),
            key: None,
        }
    }

    pub fn with_key(self, key: impl Into<String>) -> Self {
        Finding {
            key: Some(key.into()),
            ..self
        }
    }
}

/// The sentences alone.
pub(crate) fn messages(findings: Vec<Finding>) -> Vec<String> {
    findings.into_iter().map(|found| found.message).collect()
}
