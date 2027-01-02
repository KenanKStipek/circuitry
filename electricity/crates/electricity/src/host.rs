//! What an app that embeds electricity brings along for a run
//! ([`crate::run_orchestration_with`]): models and tools of its own, by names
//! that a document uses like Circuitry's.

use electricity_bytecode::OwnNames;
use electricity_bytecode::adapter_names::ADAPTER_NAMES;
use electricity_bytecode::plugin_names::PLUGIN_NAMES;
use electricity_tools::{ToolPlugin, ToolRegistry};
use electricity_value::{Value, pycompat::py_strip};
use electricity_vm::adapter::{Adapter, AdapterError, AdapterRegistry};
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

/// The adapter of a run without a prompt.
const NO_ADAPTER: &str = "_noop";

type NewAdapter = dyn Fn(&str, &Value) -> Result<Box<dyn Adapter>, AdapterError>;

/// The app's own adapters and tools. A run is on one thread, and so is its
/// `Host`: runs beside each other have one each. It can serve one run after
/// another.
#[derive(Clone, Default)]
pub struct Host {
    adapters: Vec<(String, Rc<NewAdapter>)>,
    tools: Vec<Rc<dyn ToolPlugin>>,
    names: OwnNames,
}

impl Host {
    pub fn new() -> Self {
        Host::default()
    }

    /// Adds an adapter. *build* makes one for each use, from the name that it
    /// has there (*name*, or an alias of it) and the settings under that name
    /// in `runtime.adapters`. `Err` if *name* can't be had.
    pub fn adapter(
        mut self,
        name: &str,
        build: impl Fn(&str, &Value) -> Result<Box<dyn Adapter>, AdapterError> + 'static,
    ) -> Result<Self, String> {
        let is_taken = ADAPTER_NAMES.contains(&name) || name == NO_ADAPTER;
        claim("adapter", name, is_taken, &mut self.names.adapters)?;
        self.adapters.push((name.to_string(), Rc::new(build)));
        Ok(self)
    }

    /// Adds a tool, under the name that it says it has. The same one runs every
    /// step that names it. `Err` if it can't have that name.
    pub fn tool(mut self, tool: impl ToolPlugin + 'static) -> Result<Self, String> {
        let name = tool.name();
        let is_taken = PLUGIN_NAMES.contains(&name)
            || electricity_tools::supported_names().contains(&name.to_string());
        claim("tool", name, is_taken, &mut self.names.tools)?;
        self.tools.push(Rc::new(tool));
        Ok(self)
    }

    /// The names of them, for a check without a run
    /// ([`electricity_compiler::CheckOptions::own_names`]).
    pub fn names(&self) -> &OwnNames {
        &self.names
    }

    pub(crate) fn add_adapters(&self, registry: &mut AdapterRegistry) {
        for (name, build) in &self.adapters {
            let build = Rc::clone(build);
            registry.register(name, Box::new(move |name, settings| build(name, settings)));
        }
    }

    pub(crate) fn tool_registry(&self) -> ToolRegistry {
        ToolRegistry::of_an_app(self.tools.iter().cloned(), self.names.clone())
    }
}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Host").field(&self.names).finish()
    }
}

/// Rules go by a name (allowlists, what a tool may do, what it takes), so each
/// stands for one thing.
fn claim(kind: &str, name: &str, is_taken: bool, own: &mut BTreeSet<String>) -> Result<(), String> {
    let shown = Value::from(name).py_repr();
    if py_strip(name).is_empty() {
        return Err(format!("An app's {kind} needs a name."));
    }
    // A document's own spelling is trimmed and in lower case before it is looked
    // up, a `:` ends the name of an adapter there, and `{{` begins a template.
    if py_strip(name).to_lowercase() != name || name.contains(':') || name.contains("{{") {
        return Err(format!(
            "The {kind} {shown} can't have this name: it has to be in lower case, without spaces \
             around it, ':' or '{{{{'."
        ));
    }
    if is_taken {
        return Err(format!(
            "The {kind} {shown} can't have this name: Circuitry has one that is called so."
        ));
    }
    if !own.insert(name.to_string()) {
        return Err(format!("The {kind} {shown} is there twice."));
    }
    Ok(())
}
