//! The names that an app brings along for one run (`electricity::Host`),
//! beside Circuitry's own. Whatever judges a name asks here.

use crate::adapter_names::ADAPTER_NAMES;
use crate::plugin_names::PLUGIN_NAMES;
use std::collections::BTreeSet;

/// The app's own names, none of which Circuitry has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnNames {
    pub adapters: BTreeSet<String>,
    pub tools: BTreeSet<String>,
}

impl OwnNames {
    /// Circuitry's adapters and these.
    pub fn all_adapters(&self) -> BTreeSet<String> {
        with(ADAPTER_NAMES, &self.adapters)
    }

    /// Circuitry's tools and these.
    pub fn all_tools(&self) -> BTreeSet<String> {
        with(PLUGIN_NAMES, &self.tools)
    }
}

fn with(names: &[&str], own: &BTreeSet<String>) -> BTreeSet<String> {
    let names = names.iter().map(|name| name.to_string());
    names.chain(own.iter().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_any_the_lists_are_circuitrys_in_their_order() {
        let none = OwnNames::default();
        assert!(none.all_adapters().iter().eq(ADAPTER_NAMES));
        assert!(none.all_tools().iter().eq(PLUGIN_NAMES));
    }
}
