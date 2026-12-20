//! EntityCohesionIR — one responsibility graph for Rust, Hy, and Python at every granularity, read from the source alone (no compile, no build, no type check,
//! no test run).
//!
//! Each reader (`python`, `hy`, `rust`) spells a module as the same IR (`ir::ModuleIr`): its definitions, the units of each function body, and its types. The
//! measures are written once over that IR:
//! - function: k_fn after Bag Unpacking and Helper Folding, branches on untransformed carriers, mode parameters (`function`);
//! - type: LCOM4 (the number DOEFF217 judges), TCC, and k_type* without the hub methods (`types`);
//! - module: k_mod over the top-level definitions and k_mod* with the Bag Hubs unpacked (`module`);
//! - ResponsibilitySpec: the one-sentence, one-clause declaration of the module, each function, and each type (`responsibility`);
//! - meso: across the modules of one crate, the types split over files, the `use super::*;`, and each boundary's effective depth (`meso::measure_meso`).
//!
//! `analyze` reads and measures one file; the gate (doeff-design-gate) compares the measures at the base and after the change for the changed paths.

mod format_captures;
mod function;
pub(crate) mod graph;
mod hy;
mod hy_effects;
mod hy_expr;
pub mod ir;
mod lines;
pub mod meso;
mod module;
mod python;
mod python_expr;
mod responsibility;
mod rust;
mod rust_body;
mod types;

use serde::Serialize;

pub use function::{CarrierBranch, FunctionCohesion, ModeKind, ModeParam};
pub use ir::{EffectDecl, EntityKind, Language, MesoFacts, ModuleIr, Visibility};
pub use meso::{measure_meso, MesoCohesion, ModuleBoundaryDepth, SplitImpl};
pub use module::{BagHub, ModuleGraph};
pub use responsibility::{ResponsibilitySpec, SpecProblem};
pub use types::TypeCohesion;

/// The counts of what the measures find in one module (a k of 2 or more, a branch, a parameter, a spec).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ViolationCounts {
    /// Functions (not folded into a caller) whose k_fn is 2 or more.
    pub split_functions: usize,
    pub carrier_branches: usize,
    pub mode_params: usize,
    /// Types whose k_type* is 2 or more.
    pub split_types: usize,
    /// k_mod* − 1 (the islands beyond the first).
    pub module_islands: usize,
    pub missing_specs: usize,
    pub compound_specs: usize,
    pub vague_specs: usize,
}

/// The measures of one module.
#[derive(Debug, Clone, Serialize)]
pub struct ModuleCohesion {
    pub path: String,
    pub language: Language,
    pub module: ModuleGraph,
    pub functions: Vec<FunctionCohesion>,
    pub types: Vec<TypeCohesion>,
    pub responsibility: Vec<ResponsibilitySpec>,
    pub counts: ViolationCounts,
}

/// Reads one source file into the IR (Err = not a .py/.hy/.rs file, or the source cannot be read).
pub fn read(rel: &str, source: &str) -> Result<ModuleIr, String> {
    read_with(rel, source, None)
}

/// Reads one source file after a change into the IR against its text `base` before the change: the same as `read`, except that the base's effects decide
/// which answer types of a Hy module are shared (`hy_effects` — a change that adds an effect does not regroup the effects the base had).
pub fn read_against(rel: &str, source: &str, base: &str) -> Result<ModuleIr, String> {
    read_with(rel, source, Some(base))
}

/// Reads one source file into the IR, passing `base` (when present) to preserve shared Hy `:answer` groupings.
fn read_with(rel: &str, source: &str, base: Option<&str>) -> Result<ModuleIr, String> {
    let mut ir = match Language::of(rel) {
        Some(Language::Python) => python::read(rel, source)?,
        Some(Language::Hy) => hy::read(rel, source, base)?,
        Some(Language::Rust) => rust::read(rel, source)?,
        None => return Err(format!("{} is not a .py, .hy, or .rs file", rel)),
    };
    if ir.language != Language::Python {
        // The types of Hy and Rust are srp_metrics' reading, so LCOM4 here is DOEFF217's number.
        ir.types = super::srp_metrics::type_shapes(rel, source)?;
    }
    Ok(ir)
}

/// Measures one module.
pub fn measure(ir: &ModuleIr) -> ModuleCohesion {
    let ctx = function::Context::new(ir);
    let functions = function::functions(&ctx);
    let types: Vec<TypeCohesion> = ir.types.iter().map(types::type_cohesion).collect();
    let module = module::module_graph(ir);
    let mut responsibility = vec![responsibility::spec_of(EntityKind::Module, &ir.rel, 1, ir.doc.as_deref())];
    // A Python main guard cannot hold a docstring; the function it calls carries the responsibility, so it is measured for cohesion but not for its spec.
    let specced = |d: &&ir::Def| matches!(d.kind, EntityKind::Function | EntityKind::Type) && !is_python_main_guard(ir, d);
    for def in ir.defs.iter().filter(specced) {
        responsibility.push(responsibility::spec_of(def.kind, &function::qualified(def), def.line, def.doc.as_deref()));
    }
    let problems = |p: SpecProblem| responsibility.iter().filter(|r| r.problem == Some(p)).count();
    let counts = ViolationCounts {
        split_functions: functions.iter().filter(|f| f.folded_into.is_none() && f.k_fn >= 2).count(),
        carrier_branches: functions.iter().map(|f| f.carrier_branches.len()).sum(),
        mode_params: functions.iter().map(|f| f.mode_params.len()).sum(),
        split_types: types.iter().filter(|t| t.k_type_star >= 2).count(),
        module_islands: module.k_mod_star.saturating_sub(1),
        missing_specs: problems(SpecProblem::Missing),
        compound_specs: problems(SpecProblem::Compound),
        vague_specs: problems(SpecProblem::Vague),
    };
    ModuleCohesion { path: ir.rel.clone(), language: ir.language, module, functions, types, responsibility, counts }
}

/// Whether `def` is the `if __name__ == "__main__":` block python.rs reads as an entity (its source is the `if` statement, where a real `def __main__` starts with `def`).
fn is_python_main_guard(ir: &ModuleIr, def: &ir::Def) -> bool {
    ir.language == Language::Python && def.name == "__main__" && def.owner.is_none() && def.text.trim_start().starts_with("if")
}

/// Reads and measures one source file.
pub fn analyze(rel: &str, source: &str) -> Result<ModuleCohesion, String> {
    read(rel, source).map(|ir| measure(&ir))
}
