//! The names of environment variables. On Windows their letter case says
//! nothing: `Path` is `PATH`.

/// *name* as it is looked up and compared: on Windows in capitals, as Python's
/// `os.environ` has it there.
pub fn variable_name(name: String) -> String {
    match cfg!(windows) {
        true => name.to_uppercase(),
        false => name,
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn a_variable_has_one_name() {
        assert_eq!(super::variable_name("Path".to_string()), "PATH");
    }
}
