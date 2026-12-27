//! Where the run is that a document is looked at for: its working directory,
//! its environment and its user's folder. That is this process's own, unless
//! another program looks at what a run would find that it starts somewhere
//! else ([`RunPlace::enter`]). electricity itself never does.

use crate::environment::variable_name;
use crate::paths::canonical;
use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What a run has that is started somewhere else.
#[derive(Clone)]
pub struct RunPlace {
    /// Its working directory, a whole path.
    pub working_dir: PathBuf,
    pub home: Option<PathBuf>,
    /// By the names that [`variable_name`] gives them.
    pub variables: HashMap<String, String>,
}

thread_local! {
    static ELSEWHERE: RefCell<Option<Rc<RunPlace>>> = const { RefCell::new(None) };
}

fn elsewhere() -> Option<Rc<RunPlace>> {
    ELSEWHERE.with(|cell| cell.borrow().clone())
}

impl RunPlace {
    /// What this thread looks up is looked up for a run there, until the guard
    /// is dropped. Its working directory gets the name that the run has for it,
    /// with every link followed.
    pub fn enter(mut self) -> Guard {
        if let Ok(real) = canonical(&self.working_dir) {
            self.working_dir = real;
        }
        let before = ELSEWHERE.with(|cell| cell.replace(Some(Rc::new(self))));
        Guard {
            before,
            _of_this_thread: PhantomData,
        }
    }
}

pub struct Guard {
    before: Option<Rc<RunPlace>>,
    _of_this_thread: PhantomData<Rc<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        ELSEWHERE.with(|cell| *cell.borrow_mut() = self.before.take());
    }
}

/// *path* as the run finds it: from its working directory.
pub fn from_working_dir(path: &Path) -> PathBuf {
    match elsewhere() {
        Some(place) => place.working_dir.join(path),
        None => path.to_path_buf(),
    }
}

/// The user's own folder.
pub fn home_dir() -> Option<PathBuf> {
    match elsewhere() {
        Some(place) => place.home.clone(),
        None => std::env::home_dir(),
    }
}

/// The environment, without what isn't text.
pub fn variables() -> HashMap<String, String> {
    if let Some(place) = elsewhere() {
        return place.variables.clone();
    }
    std::env::vars_os()
        .filter_map(|(name, value)| {
            let name = variable_name(name.into_string().ok()?);
            Some((name, value.into_string().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_elsewhere_has_its_own_folder_and_environment_for_as_long_as_it_is_looked_at() {
        let file = Path::new("a.yml");
        let own = (home_dir(), variables());
        assert_eq!(from_working_dir(file), file);
        let working_dir = std::env::temp_dir();
        let place = |home: Option<PathBuf>| RunPlace {
            working_dir: working_dir.clone(),
            home,
            variables: [("A".to_string(), "b".to_string())].into(),
        };
        let guard = place(Some("home".into())).enter();
        let real = canonical(&working_dir).unwrap();
        assert_eq!(from_working_dir(file), real.join(file));
        assert_eq!(home_dir(), Some("home".into()));
        assert_eq!(variables().len(), 1);
        drop(place(None).enter());
        assert_eq!(home_dir(), Some("home".into()));
        // Only for the thread that looks.
        let other = std::thread::spawn(|| from_working_dir(Path::new("a.yml")));
        assert_eq!(other.join().unwrap(), file);
        drop(guard);
        assert_eq!((home_dir(), variables()), own);
        assert_eq!(from_working_dir(file), file);
    }
}
