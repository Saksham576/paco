//! `unstable` in `paco.mod` turns on, by name, the features that may still
//! change in any release (spec §13).

use paco_diag::{Diagnostic, Reporter};
use paco_span::{SourceMap, Span};
use paco_syntax::ast::{Attribute, FnDecl, Item, Module, Visit, walk_fn_decl, walk_item};

use super::ProjectManifest;

/// Each unstable feature, and the attribute that uses it. The only one is for
/// the compiler's own tests.
const FEATURES: [(&str, &str); 1] = [("test-unstable", "unstable_test")];

/// Reports each name in the project's `unstable` that is no feature.
pub(crate) fn check_names(project: &ProjectManifest, sources: &mut SourceMap, reporter: &mut Reporter) {
    let known = |name: &String| FEATURES.iter().any(|(feature, _)| feature == name);
    let unknown: Vec<&String> = project.manifest.unstable.iter().filter(|name| !known(name)).collect();
    if unknown.is_empty() {
        return;
    }
    let path = project.project_dir.join("paco.mod");
    let source = std::fs::read_to_string(&path).unwrap_or_default();
    let file = sources.add_file(path.display().to_string(), source.clone());
    let field = source.find("unstable").unwrap_or(0);
    for name in unknown {
        let quoted = source[field..].find(&format!("\"{name}\"")).map(|at| (field + at, name.len() + 2));
        let (start, len) = quoted.unwrap_or((field, 0));
        reporter.push(
            Diagnostic::error(
                "PACO-E1009",
                Span::new(file, start, start + len),
                format!("this version of Paco has no unstable feature `{name}`"),
            )
            .with_note("remove it: the feature may be stable by now, or gone"),
        );
    }
}

/// Reports each unstable feature `module` uses that the project doesn't turn
/// on. `dependency` is the one `module` belongs to.
pub(crate) fn check_uses(
    module: &Module,
    dependency: Option<&str>,
    project: Option<&ProjectManifest>,
    reporter: &mut Reporter,
) {
    let mut uses = Uses(Vec::new());
    uses.visit_module(module);
    for (feature, span) in uses.0 {
        if project.is_some_and(|project| project.manifest.unstable.iter().any(|name| name == feature)) {
            continue;
        }
        let message = match dependency {
            Some(dependency) => {
                format!("`{dependency}` uses the unstable feature `{feature}`, and this project does not turn it on")
            }
            None => format!("`{feature}` is an unstable feature, and this project does not turn it on"),
        };
        let note = match project {
            Some(_) => format!("add `unstable = [\"{feature}\"]` to paco.mod; any release may change the feature"),
            None => "only a project can turn one on, in its paco.mod: `paco mod init` makes one here".to_string(),
        };
        reporter.push(Diagnostic::error("PACO-E1008", span, message).with_note(note));
    }
}

struct Uses(Vec<(&'static str, Span)>);

impl Uses {
    fn attrs(&mut self, attrs: &[Attribute]) {
        for attr in attrs {
            if let Some((feature, _)) = FEATURES.iter().find(|(_, name)| *name == attr.name) {
                self.0.push((feature, attr.span));
            }
        }
    }
}

impl Visit for Uses {
    fn visit_item(&mut self, item: &Item) {
        match item {
            Item::Struct(decl) => self.attrs(&decl.attrs),
            Item::Enum(decl) => self.attrs(&decl.attrs),
            Item::Trait(decl) => self.attrs(&decl.attrs),
            Item::Methods(block) => self.attrs(&block.attrs),
            Item::Extern(block) => self.attrs(&block.attrs),
            Item::Const(decl) => self.attrs(&decl.attrs),
            Item::Fn(_) | Item::Use(_) => {}
        }
        walk_item(self, item);
    }

    fn visit_fn_decl(&mut self, function: &FnDecl) {
        self.attrs(&function.attrs);
        walk_fn_decl(self, function);
    }
}
