//! Semantic pass: names are resolved through real block scopes, every
//! expression gets a type, and the rules of SPEC-V1 2.2 are enforced. Every
//! global call and `on EVENT` handler must exist on the chosen target
//! (DESIGN.md sections 2-3).
//!
//! Scoping follows TypeScript's `let`/`const`: a name belongs to the block
//! that declares it, inner blocks may shadow it, and it can't be used before
//! its declaration in the same function. A function body may refer to a
//! name declared later in an enclosing block; the lowering forward-declares
//! such names so the Lua sees the same variable.
//!
//! Types are inferred from values; only parameters are written. `T?` values
//! are narrowed by `x != null`, `x == null`, a bare `x` in a condition, `!`,
//! `&&`, `||` and early returns.

use selu_diagnostics::{Diagnostic, Span};
use selu_manifest::Manifest;
use selu_syntax::{Expr, ExprKind, Param, Program, Stmt, StmtKind, TypeExpr};
use std::collections::HashMap;

mod aliases;
pub mod boundary;
pub mod foreign;
pub use aliases::shape_of;
mod api;
mod classes;
mod frame_families;
mod frames;
mod generics;
mod index;
mod modules;
pub mod restrictions;
pub mod saved;
pub use modules::{ModuleBindings, ModuleExport, ModuleExports, reserved_module_path};
mod rules;
// One file per language area. The central `stmt`/`expr_inner` matches only
// dispatch; each area's checks live in its own file (docs/WORK-PACKAGES.md).
mod access_paths;
mod bindings;
mod data;
mod errors;
mod flow;
mod flow_state;
mod functions;
mod loops;
mod lvalues;
pub mod patterns;
pub mod taint;
pub mod targets;
pub mod types;
mod wow;

pub use classes::ClassInfo;
pub use types::{Type, TypeTable};

/// Diagnostics plus the type of every expression, for the lowering.
#[derive(Debug, Default)]
pub struct Checked {
    pub diagnostics: Vec<Diagnostic>,
    pub types: TypeTable,
}

impl Checked {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == selu_diagnostics::Severity::Error)
    }
}

/// Only the diagnostics; see [`check_program`] for the types too.
pub fn check(program: &Program, manifest: &Manifest) -> Vec<Diagnostic> {
    check_program(program, manifest).diagnostics
}

pub fn check_program(program: &Program, manifest: &Manifest) -> Checked {
    check_program_with_options(program, manifest, CheckOptions::default())
}
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckOptions {
    pub strict_api: bool,
}
pub fn check_program_with_options(
    program: &Program,
    manifest: &Manifest,
    options: CheckOptions,
) -> Checked {
    let api_types = Default::default();
    let index = index::ManifestIndex::new(manifest);
    let mut out = rules::check_rules(program);
    let mut ctx = Ctx {
        binding_statements: bindings::module_statements(program),
        flow_info: flow::analyze(program),
        next_binding: 0,
        module: ModuleBindings::default(),
        manifest,
        index: &index,
        api_types: &api_types,
        secret_capable: restrictions::has_secrets(manifest),
        protected_functions: restrictions::protected_functions(manifest),
        protected_methods: manifest.widgets.iter().any(|w| {
            w.methods.iter().any(|d| {
                d.attributes
                    .get("IsProtectedFunction")
                    .and_then(|v| v.as_bool())
                    == Some(true)
            })
        }),
        options,
        availability: targets::Availability::new(std::slice::from_ref(manifest)),
        out: &mut out,
        scopes: Vec::new(),
        fn_depth: 0,
        returns: Vec::new(),
        loops: Vec::new(),
        function_expected: Vec::new(),
        aliases: Default::default(),
        classes: Default::default(),
        types: TypeTable::default(),
        hook_target: false,
    };
    ctx.block(&program.stmts, &[], Vec::new());
    ctx.finish_alias_diagnostics();
    let types = ctx.types;
    restrictions::check_uses(program, &types, &mut out);
    out.extend(taint::check(program, &types, false, &[]));
    Checked {
        diagnostics: out,
        types,
    }
}

/// Check one module against already checked dependencies.
pub fn check_module(
    program: &Program,
    manifest: &Manifest,
    imports: ModuleBindings,
) -> (Checked, ModuleExports) {
    check_module_targets(program, manifest, imports, std::slice::from_ref(manifest))
}

pub fn check_module_targets(
    program: &Program,
    manifest: &Manifest,
    imports: ModuleBindings,
    targets: &[Manifest],
) -> (Checked, ModuleExports) {
    check_module_targets_with_options(program, manifest, imports, targets, CheckOptions::default())
}
pub fn check_module_with_options(
    program: &Program,
    manifest: &Manifest,
    imports: ModuleBindings,
    options: CheckOptions,
) -> (Checked, ModuleExports) {
    check_module_targets_with_options(
        program,
        manifest,
        imports,
        std::slice::from_ref(manifest),
        options,
    )
}
pub fn check_module_targets_with_options(
    program: &Program,
    manifest: &Manifest,
    imports: ModuleBindings,
    targets: &[Manifest],
    options: CheckOptions,
) -> (Checked, ModuleExports) {
    PreparedTarget::new(manifest, targets).check_module(program, imports, options)
}

/// Immutable target data prepared once for all modules of a compilation.
pub struct PreparedTarget {
    manifest: Manifest,
    index: index::ManifestIndex,
    api_types: std::cell::RefCell<HashMap<(usize, usize, bool), Type>>,
    availability: targets::Availability,
    secret_capable: bool,
    protected_functions: Vec<Type>,
    protected_methods: bool,
}
impl PreparedTarget {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn new(primary: &Manifest, targets: &[Manifest]) -> Self {
        let manifest = targets::with_fallbacks(primary, targets);
        let secret_capable = restrictions::has_secrets(&manifest);
        let protected_functions = restrictions::protected_functions(&manifest);
        let protected_methods = manifest.widgets.iter().any(|w| {
            w.methods.iter().any(|d| {
                d.attributes
                    .get("IsProtectedFunction")
                    .and_then(|v| v.as_bool())
                    == Some(true)
            })
        });
        let index = index::ManifestIndex::new(&manifest);
        Self {
            manifest,
            index,
            api_types: Default::default(),
            availability: targets::Availability::new(targets),
            secret_capable,
            protected_functions,
            protected_methods,
        }
    }
    pub fn check_module(
        &self,
        program: &Program,
        imports: ModuleBindings,
        options: CheckOptions,
    ) -> (Checked, ModuleExports) {
        let timing = std::env::var_os("SELU_TIMINGS").is_some();
        let clock = std::time::Instant::now();
        let manifest = &self.manifest;
        let classes = classes::ClassContext::from_imports(&imports);
        let mut out = rules::check_rules(program);
        let mut ctx = Ctx {
            binding_statements: bindings::module_statements(program),
            flow_info: flow::analyze(program),
            next_binding: 0,
            module: imports,
            manifest,
            index: &self.index,
            api_types: &self.api_types,
            secret_capable: self.secret_capable,
            protected_functions: self.protected_functions.clone(),
            protected_methods: self.protected_methods,
            options,
            availability: self.availability.clone(),
            out: &mut out,
            scopes: Vec::new(),
            fn_depth: 0,
            returns: Vec::new(),
            loops: Vec::new(),
            function_expected: Vec::new(),
            aliases: Default::default(),
            classes,
            types: TypeTable::default(),
            hook_target: false,
        };
        let setup = clock.elapsed();
        ctx.block(&program.stmts, &[], Vec::new());
        let body = clock.elapsed() - setup;
        ctx.finish_alias_diagnostics();
        let context = std::sync::Arc::new(ctx.class_type_names());
        for d in ctx.aliases.declarations.values() {
            ctx.aliases
                .contexts
                .entry(aliases::declaration_key(d))
                .or_insert_with(|| context.clone());
        }
        let type_contexts = std::sync::Arc::new(ctx.aliases.contexts.clone());
        let classes = std::sync::Arc::new(ctx.classes.infos.clone());
        for e in ctx.module.exports.values_mut() {
            e.type_contexts = type_contexts.clone();
            e.classes = classes.clone();
        }
        // Re-exports keep the defining module's signature (its classes and
        // type contexts), so they are added after the snapshot above.
        modules::publish_reexports(&program.stmts, &mut ctx.module);
        if timing {
            eprintln!(
                "timing checker setup {:.6}s body {:.6}s finish {:.6}s",
                setup.as_secs_f64(),
                body.as_secs_f64(),
                (clock.elapsed() - setup - body).as_secs_f64()
            );
        }
        let exports = ctx.module.exports;
        let types = ctx.types;
        restrictions::check_uses(program, &types, &mut out);
        out.extend(taint::check(program, &types, false, &[]));
        (
            Checked {
                diagnostics: out,
                types,
            },
            exports,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Const,
    Let,
    Function,
    Param,
    Global,
    Import,
    Saved,
}

#[derive(Debug, Clone)]
struct Binding {
    id: BindingId,
    external: bool,
    never_written: bool,
    origin: usize,
    kind: Kind,
    ty: Type,
    /// Function nesting depth of the declaring scope.
    fn_depth: usize,
    /// False until the declaration statement has run.
    ready: bool,
}

/// A narrower type for a name inside part of a scope (`x` is a `number`, not
/// a `number?`, after `if (x == null) return;`).
#[derive(Debug, Clone, PartialEq)]
struct Narrow {
    external: bool,
    field: bool,
    ty: Type,
    fn_depth: usize,
}

#[derive(Clone, Default)]
struct Scope {
    names: HashMap<String, Binding>,
    narrowed: HashMap<FactKey, Narrow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BindingId(usize);
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum FactKey {
    Binding(BindingId),
    Field(BindingId),
    Capability(String),
    Path(access_paths::AccessPath),
}
type Narrowings = Vec<(FactKey, Type)>;
type FlowState = HashMap<FactKey, Narrow>;

struct Ctx<'a> {
    flow_info: flow::FlowInfo,
    next_binding: usize,
    binding_statements: std::collections::HashSet<selu_syntax::ExprId>,
    secret_capable: bool,
    protected_functions: Vec<Type>,
    protected_methods: bool,
    options: CheckOptions,
    module: ModuleBindings,
    aliases: aliases::Aliases,
    classes: classes::ClassContext,
    loops: Vec<loops::LoopCtx>,
    manifest: &'a Manifest,
    index: &'a index::ManifestIndex,
    api_types: &'a std::cell::RefCell<HashMap<(usize, usize, bool), Type>>,
    availability: targets::Availability,
    out: &'a mut Vec<Diagnostic>,
    scopes: Vec<Scope>,
    fn_depth: usize,
    /// Per function being checked: the type and span of every `return`.
    returns: Vec<Vec<(Type, Span)>>,
    function_expected: Vec<Option<Type>>,
    types: TypeTable,
    /// Resolving the method a `hook` names: its result never reaches Selu
    /// code (a post-hook sees only the arguments), so an untyped result is
    /// no unchecked value there.
    hook_target: bool,
}

fn err(code: &str, msg: impl Into<String>, span: &Span) -> Diagnostic {
    Diagnostic::error(code, msg).with_span(span.clone())
}

/// "a number", "a string?" for messages.
fn a(t: &Type) -> String {
    match t {
        Type::Null => "`null`".into(),
        Type::Void => "nothing".into(),
        Type::Function { .. } => "a function".into(),
        t => format!("a `{t}`"),
    }
}

impl Ctx<'_> {
    fn target(&self) -> String {
        self.manifest.target_string()
    }

    fn missing(&mut self, name: &str, span: Span) {
        let target = self.target();
        self.out.push(
            Diagnostic::error(
                "SELU0301",
                format!(
                    "`{name}` does not exist on target {target}; this call would fail when the game loads it"
                ),
            )
            .with_span(span)
            .with_label(format!("no `{name}` on {target}"))
            .with_help("check the spelling, declare it, pick another target, or guard the call for a target that has it"),
        );
    }

    // ---- scopes -------------------------------------------------------

    /// The binding for `name` and the index of its scope.
    fn lookup(&self, name: &str) -> Option<(usize, &Binding)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, s)| s.names.get(name).map(|b| (i, b)))
    }

    /// The type of `name` at this point: a narrowing that applies here, or
    /// the declared type. A narrowing made in another function only applies
    /// to a `const`, since a `let` may change before that function runs.
    fn type_of(&self, name: &str) -> Option<Type> {
        let (at, b) = self.lookup(name)?;
        for scope in self.scopes[at..].iter().rev() {
            if let Some(n) = scope.narrowed.get(&FactKey::Binding(b.id))
                && (n.fn_depth == self.fn_depth || (b.never_written && !n.external))
            {
                return Some(n.ty.clone());
            }
        }
        Some(b.ty.clone())
    }

    /// Declares `name` in the innermost scope; only parameters start ready.
    fn declare(&mut self, name: &str, span: &Span, kind: Kind, ty: Type) {
        if name == "_G" {
            self.out
                .push(err("SELU0648", "`_G` cannot be bound in Selu", span));
        }
        self.reserved_error_name(name, span);
        let external = self.flow_info.captured.contains(&span.start)
            || self.flow_info.exports.contains(&span.start)
            || kind == Kind::Global;
        self.declare_classified(name, span, kind, ty, external);
    }
    fn declare_classified(
        &mut self,
        name: &str,
        span: &Span,
        kind: Kind,
        ty: Type,
        external: bool,
    ) {
        let fn_depth = self.fn_depth;
        let id = BindingId(self.next_binding);
        self.next_binding += 1;
        let scope = self.scopes.last_mut().expect("a scope is open");
        if scope.names.contains_key(name) {
            self.out.push(
                err("SELU0312", format!("`{name}` is already declared in this block"), span)
                    .with_help(format!(
                        "rename one of them, or assign with `{name} = ...;` instead of declaring it again"
                    )),
            );
            return;
        }
        scope.names.insert(
            name.to_string(),
            Binding {
                id,
                never_written: !external && !self.flow_info.written.contains(&span.start),
                external,
                origin: span.start,
                kind,
                ty,
                fn_depth,
                ready: kind == Kind::Param,
            },
        );
    }

    /// Marks the declaration in the innermost scope as run, with its type.
    fn finish_decl(&mut self, name: &str, ty: Type) {
        if let Some(b) = self.scopes.last_mut().and_then(|s| s.names.get_mut(name)) {
            b.ready = true;
            b.ty = ty;
        }
    }

    fn annotation(&mut self, t: &Option<TypeExpr>) -> Option<Type> {
        let t = t.as_ref()?;
        Some(if types::is_void(t) {
            Type::Void
        } else {
            self.data_annotation(t)
        })
    }

    fn param_types(&mut self, params: &[Param]) -> Vec<Type> {
        params
            .iter()
            .map(|p| {
                if p.rest || p.default.is_some() {
                    self.params_with_extras(p);
                }
                self.annotation(&p.ty).unwrap_or(Type::Untyped)
            })
            .collect()
    }

    /// A block: opens a scope, declares everything the block declares (so a
    /// use before the declaration finds the right binding, not an outer
    /// one), then checks the statements in order.
    fn block(&mut self, stmts: &[Stmt], params: &[(Param, Type)], narrowings: Narrowings) {
        self.scopes.push(Scope::default());
        self.narrow_here(narrowings);
        for (p, ty) in params {
            let saved = self.types.saved_parameters.contains(&p.span.start);
            self.declare(
                &p.name,
                &p.span,
                if saved { Kind::Saved } else { Kind::Param },
                ty.clone(),
            );
            if saved {
                self.finish_decl(&p.name, ty.clone());
            }
        }
        self.declare_block_imports(stmts);
        if self.scopes.len() == 1 {
            self.addon_module_rules(stmts);
        }
        self.predeclare_aliases(stmts);
        self.predeclare_class_names(stmts);
        let top = self.scopes.len() == 1;
        for s in stmts {
            // `export function f` declares `f` like `function f`.
            let s = match &s.kind {
                StmtKind::Export(inner) => inner.as_ref(),
                _ => s,
            };
            match &s.kind {
                StmtKind::Saved { .. } => self.declare_saved(s),
                StmtKind::Class(c) => self.declare_class(c),
                StmtKind::VarDecl {
                    is_const,
                    name,
                    name_span,
                    ty,
                    ..
                } => {
                    // Until the declaration runs, a function body that uses
                    // the name sees its written type, or an unchecked one.
                    let kind = if *is_const { Kind::Const } else { Kind::Let };
                    let t = ty.as_ref().map(types::resolve_quiet);
                    self.declare(name, name_span, kind, t.unwrap_or(Type::Untyped));
                }
                StmtKind::FuncDecl {
                    name,
                    name_span,
                    type_params,
                    params,
                    ret,
                    ..
                } => {
                    // The return type is known only after the body; until then
                    // calls see an unchecked result.
                    let slots = self.enter_type_params(name_span, type_params, true);
                    let ret = self.annotation(ret).unwrap_or(Type::Untyped);
                    let ty = self.function_signature(params, ret);
                    self.leave_type_params(&slots);
                    let ty = generics::with_type_params(ty, slots);
                    self.declare(name, name_span, Kind::Function, ty);
                }
                StmtKind::Global {
                    name, name_span, ..
                } => self.declare_global(name, name_span, &s.span, top),
                StmtKind::Destructure {
                    is_const, pattern, ..
                } => {
                    let kind = if *is_const { Kind::Const } else { Kind::Let };
                    for (name, span) in pattern_names(pattern) {
                        self.declare(name, span, kind, Type::Untyped);
                    }
                }
                _ => {}
            }
        }
        for s in stmts {
            self.stmt(s);
        }
        if top {
            let context = std::sync::Arc::new(self.class_type_names());
            for d in self.aliases.declarations.values().filter(|d| {
                stmts
                    .first()
                    .is_some_and(|s| d.name_span.file == s.span.file)
            }) {
                self.aliases
                    .contexts
                    .insert(aliases::declaration_key(d), context.clone());
            }
        }
        self.close_scope();
    }

    fn declare_global(&mut self, name: &str, name_span: &Span, stmt_span: &Span, top: bool) {
        if !top {
            self.out.push(
                err(
                    "SELU0316",
                    "`global` can only be used at the top level of a file",
                    stmt_span,
                )
                .with_help(format!(
                    "move `global {name} = ...;` to the top level, and assign it here with `{name} = ...;`"
                )),
            );
        } else if self.index.has_global(name) {
            self.out.push(
                err(
                    "SELU0312",
                    format!(
                        "`{name}` is already a global of the game on target {}",
                        self.target()
                    ),
                    name_span,
                )
                .with_help("pick a name with your addon's prefix, for example `MyAddon_Settings`"),
            );
        } else {
            self.declare(name, name_span, Kind::Global, Type::Untyped);
        }
    }

    /// Checks a function body and returns its return type: the written one,
    /// or the one inferred from its `return` statements.
    fn function_body(
        &mut self,
        params: &[Param],
        param_types: Vec<Type>,
        written_ret: Option<Type>,
        ret_span: &Span,
        body: &[Stmt],
    ) -> Type {
        let entry_flow = self.flow_state();
        let loops = std::mem::take(&mut self.loops);
        self.fn_depth += 1;
        self.returns.push(Vec::new());
        let params: Vec<(Param, Type)> = params.iter().cloned().zip(param_types).collect();
        self.function_block(body, &params, written_ret.as_ref());
        let returns = self.returns.pop().unwrap_or_default();
        self.fn_depth -= 1;
        self.loops = loops;
        self.restore_flow(entry_flow);
        if let Some(written) = written_ret {
            for (t, span) in &returns {
                let ok = if *t == Type::Void {
                    written == Type::Void || written.is_optional() || written.is_open()
                } else {
                    t.assignable_to(&written)
                };
                if !ok {
                    self.out.push(api::mismatch_help(
                        err(
                            "SELU0337",
                            format!(
                                "this returns {}, but the function says it returns {}",
                                a(t),
                                a(&written)
                            ),
                            span,
                        ),
                        t,
                        &written,
                    ));
                }
            }
            if shape_of(&written) != Type::Void && !written.is_open() && !always_exits(body) {
                let help = if written.is_optional() {
                    "add a `return` statement on every path (for example `return null;`), or change the return type to `void`"
                } else {
                    "add a `return` statement on every path, or change the return type to `void`"
                };
                self.out.push(
                    err(
                        "SELU0378",
                        format!("not all paths return {}", a(&written)),
                        ret_span,
                    )
                    .with_help(help),
                );
            }
            return written;
        }
        infer_return(&returns, self.out)
    }

    // ---- statements ---------------------------------------------------

    fn stmt(&mut self, s: &Stmt) {
        if let StmtKind::TypeDecl(d) = &s.kind {
            self.reserved_error_name(&d.name, &d.name_span);
            for (i, (n, _)) in d.params.iter().enumerate() {
                self.reserved_error_name(n, &d.param_spans[i]);
            }
        }
        match &s.kind {
            StmtKind::Try { .. } | StmtKind::Throw { .. } => self.error_stmt(s),
            StmtKind::Saved { .. } | StmtKind::Migrate { .. } => self.saved_stmt(s),
            StmtKind::VarDecl {
                is_const,
                name,
                name_span,
                ty,
                init,
            } => {
                let written = self.annotation(ty);
                let ty = self.declared_type(*is_const, name, name_span, written, init.as_deref());
                self.finish_decl(name, ty);
                if let Some(e) = init
                    && let Some((_, b)) = self.lookup(name)
                {
                    let path = access_paths::AccessPath {
                        root: access_paths::Root::Binding(b.id),
                        steps: vec![],
                    };
                    self.types.origin_initializers.insert(path, *e.clone());
                }
            }
            StmtKind::Global {
                name,
                name_span,
                init,
            } => {
                let t = self.value(init);
                let t = self.inferred(name, name_span, t);
                self.finish_decl(name, t);
            }
            StmtKind::FuncDecl {
                name,
                name_span,
                type_params,
                params,
                ret: ret_expr,
                body,
            } => {
                // Inside a generic function its type parameters are opaque:
                // values of T can be passed along, never read as something else.
                let slots = self.enter_type_params(name_span, type_params, false);
                // Ready before the body, so a function can call itself.
                let declared = self.type_of(name);
                self.finish_decl(name, declared.clone().unwrap_or(Type::Error));
                if let Some(Type::Function {
                    params: param_types,
                    ret,
                    required,
                    rest,
                    ..
                }) = declared
                {
                    let written = (*ret != Type::Untyped).then_some(*ret);
                    let ret_span = ret_expr.as_ref().map_or(name_span, |r| &r.span);
                    let saved_this = self.classes.receiver.take();
                    let ret = self.function_body(
                        params,
                        functions::body_param_types(params, &param_types, rest.as_deref()),
                        written,
                        ret_span,
                        body,
                    );
                    self.classes.receiver = saved_this;
                    let checked = Type::Function {
                        multiple_results: false,
                        unspecified_callback: false,
                        api: Default::default(),
                        api_semantics: Default::default(),
                        params: self.checked_parameter_types(params, param_types),
                        ret: Box::new(ret),
                        required,
                        rest,
                    };
                    self.finish_decl(name, generics::with_type_params(checked, slots.clone()));
                }
                self.leave_type_params(&slots);
            }
            StmtKind::OnHandler {
                event,
                params,
                body,
            } => {
                self.target_event(event, &s.span);
                let entry = self.manifest.event(event).cloned();
                if entry.is_none() {
                    self.out.push(
                        err(
                            "SELU0302",
                            format!(
                                "event `{event}` does not exist on target {}; the handler would never run",
                                self.target()
                            ),
                            &s.span,
                        )
                        .with_help("check the event spelling, or pick a target that has it"),
                    );
                }
                // Parameter types come from the event in the manifest.
                let mut param_types = self.param_types(params);
                if let Some(entry) = entry {
                    let payload = self.api_event_types(&entry, params, &s.span);
                    for (i, (t, p)) in param_types.iter_mut().zip(payload).enumerate() {
                        if *t == Type::Untyped {
                            *t = p;
                        } else if !p.assignable_to(t) {
                            self.out.push(err("SELU0486",format!("event parameter `{}` on {} has type {p}, incompatible with {t}",params[i].name,self.target()),&params[i].span));
                        }
                    }
                }
                self.function_body(params, param_types, Some(Type::Untyped), &s.span, body);
            }
            StmtKind::Return(e) => {
                let t = match e {
                    Some(e) => self.function_return(e),
                    None => Type::Void,
                };
                if let Some(r) = self.returns.last_mut() {
                    r.push((t, s.span.clone()));
                } else {
                    self.out.push(err(
                        "SELU0317",
                        "`return` can only be used inside a function or handler",
                        &s.span,
                    ));
                }
            }
            StmtKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let (yes, no) = self.condition(cond);
                self.restore_flow(yes);
                self.block(then_branch, &[], vec![]);
                let then_out = self.flow_state();
                self.restore_flow(no);
                if let Some(e) = else_branch {
                    self.block(e, &[], vec![]);
                }
                let else_out = self.flow_state();
                let mut outgoing = Vec::new();
                if !always_exits(then_branch) {
                    outgoing.push(then_out);
                }
                if !else_branch.as_deref().is_some_and(always_exits) {
                    outgoing.push(else_out);
                }
                self.restore_flow(flow_state::intersect(outgoing));
            }
            StmtKind::Block(b) => self.block(b, &[], Vec::new()),
            StmtKind::While { .. }
            | StmtKind::DoWhile { .. }
            | StmtKind::For { .. }
            | StmtKind::Break
            | StmtKind::Continue => self.loop_stmt(s),
            StmtKind::ForOf { .. } => self.for_of(s),
            StmtKind::Destructure { .. } => self.destructure(s),
            StmtKind::TypeDecl(d) => self.check_alias(d),
            StmtKind::Import { .. } => self.import_stmt(s),
            StmtKind::AddonDecl { .. } => self.addon_decl(s),
            StmtKind::ExportAddon { .. } => self.export_addon(s),
            StmtKind::Export(inner) => self.export_stmt(s, inner),
            StmtKind::Class(c) => self.class_decl(s, c),
            StmtKind::Expr(e) => {
                // A statement may be a call returning nothing.
                self.expr(e);
            }
        }
    }

    /// The type of a declared variable, from its written type and value.
    fn declared_type(
        &mut self,
        is_const: bool,
        name: &str,
        name_span: &Span,
        written: Option<Type>,
        init: Option<&Expr>,
    ) -> Type {
        let Some(init) = init else {
            return match written {
                Some(t) if t.is_optional() && !is_const => t,
                Some(t) if !is_const && !t.is_open() => {
                    self.out.push(
                        err("SELU0322", format!("`{name}` has no starting value"), name_span)
                            .with_help(format!(
                                "give it one (`let {name}: {t} = ...;`), or allow null: `let {name}: {t}? = null;`"
                            )),
                    );
                    t
                }
                Some(t) if !is_const => t,
                _ => {
                    let keyword = if is_const { "const" } else { "let" };
                    self.out.push(
                        err(
                            "SELU0321",
                            format!("`{name}` needs a starting value"),
                            name_span,
                        )
                        .with_help(format!("write `{keyword} {name} = ...;`")),
                    );
                    written.unwrap_or(Type::Error)
                }
            };
        };
        let t = self.data_initializer(init, written.as_ref());
        match written {
            Some(w) => {
                if !t.assignable_to(&w) {
                    self.out.push(api::mismatch_help(
                        err(
                            "SELU0336",
                            format!("`{name}` is {}, but this value is {}", a(&w), a(&t)),
                            &init.span,
                        ),
                        &t,
                        &w,
                    ));
                }
                w
            }
            None => self.inferred(name, name_span, t),
        }
    }

    /// The type a declaration without a written type gets from its value.
    fn inferred(&mut self, name: &str, name_span: &Span, t: Type) -> Type {
        match t {
            Type::Null => {
                self.out.push(
                    err(
                        "SELU0321",
                        format!(
                            "`{name}` needs a type: `null` alone doesn't say what it will hold"
                        ),
                        name_span,
                    )
                    .with_help(format!(
                        "write the type, for example `let {name}: number? = null;`"
                    )),
                );
                Type::Error
            }
            Type::Void => Type::Error,
            t => t,
        }
    }

    // ---- names --------------------------------------------------------

    fn test_intrinsic_error(&mut self, name: &str, span: &Span) -> bool {
        if self.lookup(name).is_none()
            && matches!(
                name,
                "describe" | "test" | "beforeEach" | "expect" | "sim" | "perf"
            )
            && !span.file.ends_with(".test.selu")
        {
            self.out.push(
                err(
                    "SELU0620",
                    "test intrinsics are only available in .test.selu files",
                    span,
                )
                .with_help("move this code into a .test.selu file"),
            );
            return true;
        }
        false
    }

    fn read(&mut self, name: &str, span: &Span) -> Type {
        if self.test_intrinsic_error(name, span) {
            return Type::Error;
        }
        if let Some(t) = self.target_read(name, span) {
            return t;
        }
        self.saved_access(name, span);
        match self.lookup(name).map(|(_, b)| b.clone()) {
            Some(b) => {
                self.check_ready(name, &b, span);
                self.type_of(name).unwrap_or(Type::Error)
            }
            None if self.index.has_global(name) => {
                let t = self.api_global(name);
                // `Constants` is the root of the documented constants tables
                // (like `Enum`); its members are typed where they are read.
                if name != "Constants" {
                    self.untyped_game(name, &t, span);
                }
                t
            }
            None => {
                self.out.push(
                    err("SELU0310", format!("`{name}` is not declared"), span)
                        .with_label(format!(
                            "no variable, function or game global `{name}` on {}",
                            self.target()
                        ))
                        .with_help(format!(
                            "declare it first, for example `const {name} = ...;`, or check the spelling"
                        )),
                );
                Type::Error
            }
        }
    }

    fn check_ready(&mut self, name: &str, b: &Binding, span: &Span) {
        // Inside a nested function the name is read later, when the function
        // runs, so only a use in the declaring function itself is too early.
        if b.ready || b.fn_depth != self.fn_depth {
            return;
        }
        let (msg, help) = if b.kind == Kind::Function {
            (
                format!("`{name}` is called before its declaration"),
                format!("move `function {name}` above this line"),
            )
        } else {
            (
                format!("`{name}` is used before its declaration"),
                format!("move the declaration of `{name}` above this line"),
            )
        };
        self.out.push(err("SELU0313", msg, span).with_help(help));
    }

    /// `name = value;` where the value has type `value`.
    fn write(&mut self, name: &str, span: &Span, value: &Type) {
        self.saved_access(name, span);
        if self.module_write(name, span) {
            return;
        }
        let Some((_, b)) = self.lookup(name).map(|(i, b)| (i, b.clone())) else {
            if self.index.has_global(name) {
                self.out.push(
                    err("SELU0315", format!("`{name}` belongs to the game and can't be replaced"), span)
                        .with_help("replacing a game global breaks other addons and Blizzard's UI; to run code when it is called, use `hook(...)`"),
                );
            } else {
                self.out.push(
                    err("SELU0314", format!("`{name}` is not declared; writing a global needs `global`"), span)
                        .with_help(format!(
                            "declare a local with `let {name} = ...;`, or a global at the top of the file with `global {name} = ...;`"
                        )),
                );
            }
            return;
        };
        self.check_ready(name, &b, span);
        match b.kind {
            Kind::Const | Kind::Saved => {
                self.out.push(
                    err(
                        "SELU0311",
                        format!("`{name}` is a `const` and can't be assigned again"),
                        span,
                    )
                    .with_help(format!(
                        "declare `{name}` with `let` if its value needs to change"
                    ))
                    .with_fix(format!("change `const {name}` to `let {name}`")),
                );
                return;
            }
            Kind::Function => {
                self.out.push(
                    err(
                        "SELU0311",
                        format!("`{name}` is a function and can't be assigned"),
                        span,
                    )
                    .with_help(format!("use a `let` variable if `{name}` needs to change")),
                );
                return;
            }
            Kind::Let | Kind::Param | Kind::Global | Kind::Import => {}
        }
        if !value.assignable_to(&b.ty) {
            self.out.push(api::mismatch_help(
                err(
                    "SELU0336",
                    format!("`{name}` is {}, but this value is {}", a(&b.ty), a(value)),
                    span,
                ),
                value,
                &b.ty,
            ));
            return;
        }
        self.kill_binding(b.id);
        if !value.is_open() && value.assignable_to(&b.ty) {
            self.narrow_here(vec![(FactKey::Binding(b.id), value.clone())]);
        }
    }

    // ---- expressions --------------------------------------------------

    /// An expression whose value is used (stored, passed, returned, an
    /// operand): it must be a real value.
    fn value(&mut self, e: &Expr) -> Type {
        let t = self.expr(e);
        if crate::game_iterator(&t).is_some()
            || matches!(&t, Type::Tuple(ts) if ts.iter().any(|t| crate::game_iterator(t).is_some()))
        {
            self.out.push(err(
                "SELU0357",
                "an API iterator triple must be called directly in a for ... of loop",
                &e.span,
            ));
            return Type::Error;
        }
        let t = self.check_tuple_value(e, t);
        match t {
            Type::Cond => {
                self.out.push(
                    err("SELU0327", "this `&&`/`||` mixes in a value that may be null, so its result isn't a boolean", &e.span)
                        .with_help("use it directly in an `if`, or compare first: `x != null && ...`"),
                );
                Type::Error
            }
            Type::Void => {
                self.out.push(err(
                    "SELU0332",
                    "this call returns nothing, so it has no value to use",
                    &e.span,
                ));
                Type::Error
            }
            t => t,
        }
    }

    /// An expression used as a condition (SPEC-V1 2.2: a `boolean` or a
    /// `T?`), and the narrowings that hold when it is true and when false.
    fn condition(&mut self, e: &Expr) -> (FlowState, FlowState) {
        self.flow_condition(e)
    }

    fn check_condition_type(&mut self, e: &Expr, t: &Type) {
        let projected = self.check_tuple_value(e, t.clone());
        let shaped = shape_of(&projected);
        let t = &shaped;
        if matches!(t, Type::Tuple(_)) {
            self.tuple_condition(e);
            return;
        }
        let fix = match t {
            Type::Unknown => {
                "narrow it first with `typeof x == \"number\"` or another explicit type check"
            }
            Type::Number => "compare it: `count != 0` or `count > 0`",
            Type::String => "compare it: `text != \"\"`",
            Type::Void => "this call returns nothing; call it on its own line",
            Type::Function { .. } => "did you mean to call it?",
            _ => return,
        };
        self.out.push(
            err(
                "SELU0328",
                format!("a condition must be a `boolean` or a value that may be null, not {}", a(t)),
                &e.span,
            )
            .with_help("Lua treats 0 and \"\" as true and JavaScript as false, so Selu asks you to say which you mean")
            .with_fix(fix),
        );
    }

    /// What a true or false condition says about optional names.
    fn widget_narrowings(&self, e: &Expr) -> Option<(Narrowings, Narrowings)> {
        if let ExprKind::Call { callee, args } = &e.kind
            && matches!(&callee.kind, ExprKind::Ident(n) if n == "readable")
            && self.lookup("readable").is_none()
            && args.len() == 1
        {
            return self.widget_narrowings(&args[0]);
        }
        let (call, tag, equal) = match &e.kind {
            ExprKind::Call { callee, args } if args.len() == 1 => {
                let ExprKind::Member { name, .. } = &callee.kind else {
                    return None;
                };
                if name != "IsObjectType" {
                    return None;
                }
                (callee.as_ref(), &args[0], true)
            }
            ExprKind::Binary { op, left, right } if op == "==" || op == "!=" => {
                let (call, tag) = if matches!(left.kind, ExprKind::Call { .. }) {
                    (left, right)
                } else {
                    (right, left)
                };
                let call = if let ExprKind::Call { callee, args } = &call.kind
                    && matches!(&callee.kind, ExprKind::Ident(n) if n == "readable")
                    && self.lookup("readable").is_none()
                    && args.len() == 1
                {
                    &args[0]
                } else {
                    call
                };
                let ExprKind::Call { callee, args } = &call.kind else {
                    return None;
                };
                let ExprKind::Member { name, .. } = &callee.kind else {
                    return None;
                };
                if name != "GetObjectType" || !args.is_empty() {
                    return None;
                }
                (callee.as_ref(), tag.as_ref(), op == "==")
            }
            _ => return None,
        };
        let ExprKind::Member { object, .. } = &call.kind else {
            return None;
        };
        let ExprKind::Str(name) = &tag.kind else {
            return None;
        };
        let source = self.checked_access_type(object)?;
        if !matches!(shape_of(&source), Type::Widget(..))
            || api::widget_decl(self.manifest, name).is_none()
        {
            return None;
        }
        let target = api::widget(self.manifest, name);
        // A guard can only select a subtype of the receiver's declared hierarchy.
        if !target.assignable_to(&source) {
            return None;
        }
        let yes = vec![(self.access_key(object)?, target)];
        Some(if equal { (yes, vec![]) } else { (vec![], yes) })
    }

    fn narrowings(&self, e: &Expr) -> (Narrowings, Narrowings) {
        if let Some(n) = self.widget_narrowings(e) {
            return n;
        }
        if let Some(n) = self.alias_narrowings(e) {
            return n;
        }
        if let Some(n) = self.has_narrowings(e) {
            return n;
        }
        let optional_name = |x: &Expr| -> Option<(FactKey, Type)> {
            let ty = self.checked_access_type(x)?;
            match self.alias_shape(ty.clone()) {
                Type::Optional(_) => Some((self.access_key(x)?, ty.non_null())),
                _ => None,
            }
        };
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::Member { .. } | ExprKind::Index { .. } => {
                match optional_name(e) {
                    Some(n) => (vec![n], vec![]),
                    None => (vec![], vec![]),
                }
            }
            ExprKind::Unary { op, expr } if op == "!" => {
                let (t, f) = self.narrowings(expr);
                (f, t)
            }
            ExprKind::Binary { op, left, right } if op == "==" || op == "!=" => {
                let name = match (&left.kind, &right.kind) {
                    (_, ExprKind::Null) => optional_name(left),
                    (ExprKind::Null, _) => optional_name(right),
                    _ => None,
                };
                let narrowed: Narrowings = name.into_iter().collect();
                if op == "!=" {
                    (narrowed, vec![])
                } else {
                    (vec![], narrowed)
                }
            }
            _ => (vec![], vec![]),
        }
    }

    fn expr(&mut self, e: &Expr) -> Type {
        let t = self.expr_inner(e);
        if matches!(e.kind, ExprKind::Call { .. } | ExprKind::New { .. }) {
            self.invalidate_external_facts();
        }

        let t = self.refresh_class_type(t);
        let t = self.restriction_value_type(e, t);
        let t = self.refined_access(e).unwrap_or(t);
        self.types.set(e.id, t.clone());
        if let Some(path) = self.access_path(e) {
            self.types.origin_paths.insert(e.id, path);
        }
        t
    }

    fn expr_inner(&mut self, e: &Expr) -> Type {
        match &e.kind {
            ExprKind::Number(_) => Type::Number,
            ExprKind::Str(_) => Type::String,
            ExprKind::Bool(_) => Type::Boolean,
            ExprKind::Null => Type::Null,
            ExprKind::Ident(name) => {
                self.mark_if_stable(name, e.id);
                self.read(name, &e.span)
            }
            ExprKind::Call { callee, args } => self.call(e, callee, args),
            ExprKind::Unary { op, expr } => {
                if op == "typeof" {
                    self.value(expr);
                    Type::String
                } else if op == "!" {
                    let t = self.expr(expr);
                    self.check_condition_type(expr, &t);
                    Type::Boolean
                } else {
                    let t = self.value(expr);
                    if !t.is_open() && shape_of(&t) != Type::Number {
                        self.out.push(err(
                            "SELU0325",
                            format!("`-` needs a number, not {}", a(&t)),
                            &expr.span,
                        ));
                    }
                    Type::Number
                }
            }
            ExprKind::Binary { op, left, right } => self.binary(e, op, left, right),
            ExprKind::Assign { target, value } => {
                let target_info = self.prepare_write(target);
                let t = self.value_expected(value, target_info.contexts.first());
                self.commit_write(target, &target_info, &t);
                Type::Void
            }
            ExprKind::Member { object, name } => {
                if let Some(t) = self.addon_field(e, object, name) {
                    return t;
                }
                let t = self
                    .target_receiver(object)
                    .unwrap_or_else(|| self.value(object));
                self.member(&t, name, e)
            }
            ExprKind::Conditional { .. }
            | ExprKind::CompoundAssign { .. }
            | ExprKind::Update { .. } => self.control_expr(e),
            ExprKind::Template { .. }
            | ExprKind::Array(_)
            | ExprKind::Object(_)
            | ExprKind::Index { .. }
            | ExprKind::OptionalMember { .. }
            | ExprKind::New { .. } => self.data_expr(e),
            ExprKind::Function { .. } => self.function_expr(e),
            ExprKind::TaggedTemplate { .. } => self.tagged_template(e),
            ExprKind::This | ExprKind::Super => self.class_expr(e),
        }
    }

    /// A construct whose package hasn't landed yet (docs/WORK-PACKAGES.md).
    fn unsupported(&mut self, what: &str, span: &Span) -> Type {
        self.out.push(
            err("SELU0390", format!("{what} isn't supported yet"), span).with_help(
                "this part of Selu is still being built; SPEC-V1.md describes how it will work",
            ),
        );
        Type::Error
    }

    fn member(&mut self, t: &Type, name: &str, object: &Expr) -> Type {
        // Another addon's declared table: a checked read.
        if let Some(t) = self.foreign_member(t, name, object) {
            return t;
        }
        let shaped = shape_of(t);
        if let Type::Union(ts) = &shaped {
            let members: Vec<_> = ts.iter().map(|t| self.member(t, name, object)).collect();
            return Type::Union(members);
        }
        if matches!(&shaped, Type::ApiOpaque(n, ts) if n == "SeluOpaqueTable" && ts.is_empty()) {
            return Type::Opaque("UnprovenTableField".into());
        }
        // A field of an unknown value (another addon's): a protected read
        // that is unknown again and never raises a Lua error.
        if shaped == Type::Unknown {
            self.types.mark_unknown_field(object.id);
            return Type::Unknown;
        }
        let t = &shaped;
        if let Some(t) = self.target_member(t, name, object) {
            return t;
        }
        let api_object = match &object.kind {
            ExprKind::Member {
                object: receiver, ..
            } if object.dotted_name().is_some_and(|n| {
                self.manifest.function(&n).is_some()
                    || (self.lookup(n.split('.').next().unwrap_or("")).is_none()
                        && api::qualified_global(self.manifest, &n).is_some())
            }) =>
            {
                receiver
            }
            _ => object,
        };
        if let Some(t) = self.api_member(t, name, api_object) {
            return t;
        }
        if *t == errors::error_type() {
            if name == "stack" {
                return Type::optional(Type::String);
            }
            if name == "message" {
                return Type::String;
            }
            if name == "value" {
                return Type::Unknown;
            }
        }
        if let Some(t) = self.class_member(t, name, object) {
            return t;
        }
        if let Some(t) = self.data_member(t, name, object) {
            return t;
        }
        match t {
            Type::Untyped if self.unknown_namespace_member(name, object) => Type::Error,
            Type::Untyped | Type::Error => Type::Untyped,
            Type::Optional(_) | Type::Null => {
                let what = object.dotted_name().unwrap_or_else(|| "this value".into());
                self.out.push(
                    err(
                        "SELU0331",
                        format!("`{what}` may be null here, so `.{name}` could fail"),
                        &object.span,
                    )
                    .with_help(format!("check it first: `if ({what} != null) {{ ... }}`")),
                );
                Type::Error
            }
            t => {
                self.out.push(err(
                    "SELU0330",
                    format!("{} has no field `{name}`", capital(&a(t))),
                    &object.span,
                ));
                Type::Error
            }
        }
    }

    fn binary(&mut self, e: &Expr, op: &str, left: &Expr, right: &Expr) -> Type {
        match op {
            "&&" | "||" => {
                self.flow_condition(e);
                let l = self.types.get(left.id).cloned().unwrap_or(Type::Error);
                let r = self.types.get(right.id).cloned().unwrap_or(Type::Error);
                match (&shape_of(&l), &shape_of(&r)) {
                    (Type::Unknown, _) | (_, Type::Unknown) => Type::Error,
                    (Type::Boolean, Type::Boolean) => Type::Boolean,
                    _ if l.is_open() || r.is_open() => Type::Untyped,
                    _ => Type::Cond,
                }
            }
            "??" => {
                let l = self.value(left);
                // An empty array or an object literal fallback takes its
                // type from the left side (`names ?? []`, `options ?? {}`).
                let contextual = matches!(&right.kind, ExprKind::Array(items) if items.is_empty())
                    || matches!(&right.kind, ExprKind::Object(_));
                let r = if contextual && l.is_optional() && !l.is_open() {
                    self.value_expected(right, Some(&l.non_null()))
                } else {
                    self.value(right)
                };
                if let Some(inner) = restrictions::secret_inner(&l) {
                    return Type::join(&inner.non_null(), &r).unwrap_or_else(|| {
                        self.out.push(
                            err(
                                "SELU0602",
                                "a secret fallback must match its readable type",
                                &e.span,
                            )
                            .with_help("choose a fallback of the same type"),
                        );
                        Type::Error
                    });
                }
                if !l.is_optional() && !l.is_open() {
                    self.out.push(
                        Diagnostic::warning("SELU0329", format!("the left side is {}, which is never null, so `??` never uses the right side", a(&l)))
                            .with_span(left.span.clone()),
                    );
                    return l;
                }
                if l == Type::Null {
                    return r;
                }
                let l = l.non_null();
                match Type::join(&l, &r) {
                    Some(t) => t,
                    None => {
                        self.out.push(err(
                            "SELU0339",
                            format!(
                                "both sides of `??` must have the same type; this is {} and {}",
                                a(&l),
                                a(&r)
                            ),
                            &e.span,
                        ));
                        Type::Error
                    }
                }
            }
            "==" | "!=" => {
                let l = self.value(left);
                let r = self.value(right);
                if Type::join(&l, &r).is_none() {
                    self.out.push(
                        err(
                            "SELU0326",
                            format!("{} and {} are never equal", capital(&a(&l)), a(&r)),
                            &e.span,
                        )
                        .with_help(
                            "Selu compares without converting types; convert one side first",
                        ),
                    );
                }
                Type::Boolean
            }
            "<" | "<=" | ">" | ">=" => {
                let l = self.value(left);
                let r = self.value(right);
                let ok = l.is_open()
                    || r.is_open()
                    || (l.operand_type() == r.operand_type()
                        && matches!(l.operand_type(), Type::Number | Type::String));
                if !ok {
                    self.out.push(err(
                        "SELU0326",
                        format!(
                            "`{op}` compares two numbers or two strings, not {} and {}",
                            a(&l),
                            a(&r)
                        ),
                        &e.span,
                    ));
                }
                Type::Boolean
            }
            _ => {
                let l = self.value(left);
                let r = self.value(right);
                self.binary_values(e, op, left, right, l, r)
            }
        }
    }

    fn binary_values(
        &mut self,
        e: &Expr,
        op: &str,
        left: &Expr,
        right: &Expr,
        l: Type,
        r: Type,
    ) -> Type {
        match op {
            "+" => {
                self.wow_join(e, left, right);
                match (&l.operand_type(), &r.operand_type()) {
                    (Type::Number, Type::Number) => Type::Number,
                    (Type::String, Type::String) => Type::String,
                    (Type::Error, _) | (_, Type::Error) => Type::Error,
                    (Type::Untyped, Type::Untyped) => {
                        self.out.push(
                            err(
                                "SELU0324",
                                "can't tell whether this `+` adds numbers or joins strings",
                                &e.span,
                            )
                            .with_help(
                                "give the values a type, for example a parameter `(count: number)`",
                            ),
                        );
                        Type::Error
                    }
                    (Type::Untyped, t @ (Type::Number | Type::String))
                    | (t @ (Type::Number | Type::String), Type::Untyped) => t.clone(),
                    _ => {
                        let help = if matches!(
                            (&l, &r),
                            (Type::Number, Type::String) | (Type::String, Type::Number)
                        ) {
                            "use a template string: `${a}${b}`"
                        } else {
                            "`+` adds two numbers or joins two strings"
                        };
                        self.out.push(
                            err(
                                "SELU0323",
                                format!("`+` can't combine {} and {}", a(&l), a(&r)),
                                &e.span,
                            )
                            .with_help(help),
                        );
                        Type::Error
                    }
                }
            }
            _ => {
                // - * / %
                for (t, side) in [(&l, left), (&r, right)] {
                    if !t.is_open() && shape_of(t) != Type::Number {
                        self.out.push(err(
                            "SELU0325",
                            format!("`{op}` needs numbers, not {}", a(t)),
                            &side.span,
                        ));
                    }
                }
                Type::Number
            }
        }
    }

    /// Records that this use of `name` can't change value (see
    /// `TypeTable::mark_stable`).
    fn mark_if_stable(&mut self, name: &str, id: selu_syntax::ExprId) {
        let stable = match self.lookup(name) {
            Some((_, b)) => matches!(b.kind, Kind::Const | Kind::Function),
            None => self.index.has_global(name),
        };
        if stable {
            self.types.mark_stable(id);
        }
    }

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Expr]) -> Type {
        if let ExprKind::OptionalMember { object, name } = &callee.kind {
            return self.optional_call(e, callee, object, name, args);
        }
        if let ExprKind::Ident(name) = &callee.kind
            && self.test_intrinsic_error(name, &callee.span)
        {
            for arg in args {
                self.value(arg);
            }
            return Type::Error;
        }
        if let Some(t) = self.frame_family(e, callee, args) {
            return t;
        }
        if let Some(t) = self.addon_global(e, callee, args) {
            return t;
        }
        if self.addon_fields_misuse(e, callee) {
            return Type::Error;
        }
        if matches!(&callee.kind, ExprKind::Ident(n) if n == "addonName" && self.lookup(n).is_none())
        {
            self.types.mark_addon_name(e.id);
            if !args.is_empty() {
                for arg in args {
                    self.value(arg);
                }
                self.out.push(
                    err("SELU0649", "addonName takes no arguments", &e.span)
                        .with_help("call addonName() for the name of the built addon"),
                );
            }
            return Type::String;
        }
        if let Some(t) = self.target_call(callee, args) {
            return t;
        }
        if let Some(t) = self.api_call(e, callee, args) {
            return t;
        }
        // Selu's own built-ins (`command`, `hook`, `log.warn`...), unless the
        // code declares a name that shadows them.
        if let Some(t) = self.builtin_call(e, callee, args) {
            return t;
        }
        if let ExprKind::Ident(name) = &callee.kind {
            self.mark_if_stable(name, callee.id);
        }
        if let Some(t) = self.data_call(e, callee, args) {
            self.saved_collection_write(callee, args);
            return t;
        }
        let callee_type = match &callee.kind {
            // `foo(...)`: a declared name, or a function the target has.
            ExprKind::Ident(name) => match self.lookup(name).map(|(_, b)| b.clone()) {
                Some(b) => {
                    self.check_ready(name, &b, &callee.span);
                    self.type_of(name).unwrap_or(Type::Error)
                }
                None => {
                    if self.manifest.function(name).is_none() {
                        self.missing(name, callee.span.clone());
                        Type::Error
                    } else {
                        Type::Untyped
                    }
                }
            },
            // `C_Foo.Bar(...)`: a namespace function the target must have,
            // unless `C_Foo` is declared in the code. Other method calls
            // (`frame.SetPoint(...)`) check their object; the methods
            // themselves are left for typed manifests.
            ExprKind::Member { object, name } => {
                let full = callee.dotted_name();
                let root = full
                    .as_deref()
                    .and_then(|f| f.split('.').next())
                    .unwrap_or("");
                if root.starts_with("C_") && self.lookup(root).is_none() {
                    let full = full.unwrap_or_default();
                    if self.manifest.function(&full).is_none() {
                        self.missing(&full, callee.span.clone());
                    }
                    Type::Untyped
                } else {
                    let t = self.data_receiver(object);
                    // A declared other addon's function field: one protected step.
                    if let Some(r) = self.foreign_member_call(e, callee, args, &t, name) {
                        return r;
                    }
                    self.function_member(&t, name, callee)
                }
            }
            _ => self.value(callee),
        };
        if let Some(r) = self.foreign_direct_call(e, callee, args, &callee_type) {
            return r;
        }
        let callee_type = self.alias_shape(callee_type);
        let callee_type = self.restriction_value_type(callee, callee_type);
        let callee_type = self.restriction_call_policy(e, &callee_type);
        self.types.set(callee.id, callee_type.clone());
        if let ExprKind::Member { object, name } = &callee.kind
            && name == "whenReady"
            && self.is_saved_root(object)
        {
            for arg in args {
                if let ExprKind::Function { params, .. } = &arg.kind {
                    for p in params {
                        self.types.saved_parameters.insert(p.span.start);
                    }
                }
            }
        }
        if matches!(callee_type, Type::Union(_)) {
            let results = callee_type
                .members()
                .iter()
                .map(|t| self.call_signature(e, callee, args, t))
                .collect();
            return Type::union(results);
        }
        self.call_signature(e, callee, args, &callee_type)
    }
    /// `object?.name(args)`: checked as `object.name(args)` on the non-null
    /// receiver. The call runs only when the receiver is there, so its result
    /// may be null (a method without a result stays without one).
    fn optional_call(
        &mut self,
        e: &Expr,
        callee: &Expr,
        object: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Type {
        let present = self.value(object).non_null();
        if present == Type::Null {
            for arg in args {
                self.value(arg);
            }
            self.types.set(callee.id, Type::Null);
            return Type::Null;
        }
        self.types.set(object.id, present);
        let member = Expr {
            string_offsets: None,
            id: callee.id,
            kind: ExprKind::Member {
                object: Box::new(object.clone()),
                name: name.to_string(),
            },
            span: callee.span.clone(),
        };
        match self.call(e, &member, args) {
            t @ (Type::Void | Type::Error | Type::Untyped) => t,
            // An API method without results.
            Type::Tuple(ts) if ts.is_empty() => Type::Tuple(ts),
            t => Type::optional(t),
        }
    }
    fn call_signature(
        &mut self,
        e: &Expr,
        callee: &Expr,
        args: &[Expr],
        callee_type: &Type,
    ) -> Type {
        // A generic function: infer its type arguments from this call and
        // check the call against the substituted signature.
        let instantiated;
        let (callee_type, arg_types) = match self.instantiate_generic(&e.span, args, callee_type) {
            Some((t, arg_types)) => {
                instantiated = t;
                (&instantiated, arg_types)
            }
            None => (callee_type, self.function_arguments(args, callee_type)),
        };
        let specialized =
            self.table_signature(callee_type, arg_types.first(), arg_types.get(1), args.len());
        let specialized = self.opaque_signature(&specialized, &arg_types);
        let callee_type = &specialized;
        self.types.set(callee.id, specialized.clone());
        if self.api_check_call(e, args, &arg_types, callee_type)
            && let Type::Function { ret, .. } = callee_type
        {
            return self.api_result(e, args, callee_type, (**ret).clone());
        }
        match callee_type.clone() {
            Type::Function {
                params,
                ret,
                required,
                rest,
                ..
            } => {
                let name = callee
                    .dotted_name()
                    .unwrap_or_else(|| "this function".into());
                if args.len() < required || (rest.is_none() && args.len() > params.len()) {
                    self.out.push(err(
                        "SELU0334",
                        format!(
                            "`{name}` takes {} argument{}, but this call passes {}",
                            params.len(),
                            if params.len() == 1 { "" } else { "s" },
                            args.len()
                        ),
                        &e.span,
                    ));
                }
                for (i, (t, arg)) in arg_types.iter().zip(args).enumerate() {
                    let Some(p) = params.get(i).or(rest.as_deref()) else {
                        continue;
                    };
                    if !t.assignable_to(p) {
                        self.out.push(api::mismatch_help(
                            err(
                                "SELU0335",
                                format!(
                                    "argument {} of `{name}` must be {}, but this is {}",
                                    i + 1,
                                    a(p),
                                    a(t)
                                ),
                                &arg.span,
                            ),
                            t,
                            p,
                        ));
                    }
                }
                *ret
            }
            Type::Untyped | Type::Error => Type::Untyped,
            t => {
                self.out.push(err(
                    "SELU0333",
                    format!("this is {}, not a function", a(&t)),
                    &callee.span,
                ));
                Type::Error
            }
        }
    }
}

/// Whether running `stmts` never reaches its end (it returns).
/// The names a destructuring pattern declares.
fn pattern_names(p: &selu_syntax::Pattern) -> Vec<(&String, &Span)> {
    match p {
        selu_syntax::Pattern::Array(items) => items.iter().flatten().map(|(n, s)| (n, s)).collect(),
        selu_syntax::Pattern::Object(items) => items.iter().map(|(_, n, s, _)| (n, s)).collect(),
    }
}

#[derive(Clone, Copy)]
struct FlowOutcome {
    falls_through: bool,
    can_break: bool,
    can_continue: bool,
}

impl FlowOutcome {
    const FALLS_THROUGH: Self = Self {
        falls_through: true,
        can_break: false,
        can_continue: false,
    };
    const TERMINATES: Self = Self {
        falls_through: false,
        can_break: false,
        can_continue: false,
    };
}

fn static_bool_cond(e: &Expr) -> Option<bool> {
    match &e.kind {
        ExprKind::Bool(b) => Some(*b),
        ExprKind::Unary { op, expr } if op == "!" => static_bool_cond(expr).map(|b| !b),
        _ => None,
    }
}

fn stmt_flow(s: &Stmt) -> FlowOutcome {
    match &s.kind {
        StmtKind::Return(_) | StmtKind::Throw { .. } => FlowOutcome::TERMINATES,
        StmtKind::Break => FlowOutcome {
            falls_through: false,
            can_break: true,
            can_continue: false,
        },
        StmtKind::Continue => FlowOutcome {
            falls_through: false,
            can_break: false,
            can_continue: true,
        },
        StmtKind::Block(b) => block_flow(b),
        StmtKind::If {
            cond,
            then_branch,
            else_branch,
        } => match static_bool_cond(cond) {
            Some(true) => block_flow(then_branch),
            Some(false) => else_branch
                .as_deref()
                .map_or(FlowOutcome::FALLS_THROUGH, block_flow),
            None => {
                let t = block_flow(then_branch);
                let e = else_branch
                    .as_deref()
                    .map_or(FlowOutcome::FALLS_THROUGH, block_flow);
                FlowOutcome {
                    falls_through: t.falls_through || e.falls_through,
                    can_break: t.can_break || e.can_break,
                    can_continue: t.can_continue || e.can_continue,
                }
            }
        },
        StmtKind::While { cond, body } => {
            if static_bool_cond(cond) == Some(true) {
                let b = block_flow(body);
                FlowOutcome {
                    falls_through: b.can_break,
                    can_break: false,
                    can_continue: false,
                }
            } else {
                FlowOutcome::FALLS_THROUGH
            }
        }
        StmtKind::For { cond, body, .. } => {
            if cond.is_none() || cond.as_deref().and_then(static_bool_cond) == Some(true) {
                let b = block_flow(body);
                FlowOutcome {
                    falls_through: b.can_break,
                    can_break: false,
                    can_continue: false,
                }
            } else {
                FlowOutcome::FALLS_THROUGH
            }
        }
        StmtKind::DoWhile { body, cond } => {
            let b = block_flow(body);
            let falls_through = if static_bool_cond(cond) == Some(true) {
                b.can_break
            } else {
                b.falls_through || b.can_break || b.can_continue
            };
            FlowOutcome {
                falls_through,
                can_break: false,
                can_continue: false,
            }
        }
        StmtKind::Try {
            body,
            catch,
            finally,
        } => {
            let b = block_flow(body);
            let try_catch = match catch {
                Some((_, handler)) => {
                    let h = block_flow(handler);
                    FlowOutcome {
                        falls_through: b.falls_through || h.falls_through,
                        can_break: b.can_break || h.can_break,
                        can_continue: b.can_continue || h.can_continue,
                    }
                }
                None => b,
            };
            match finally {
                Some(fin) => {
                    let f = block_flow(fin);
                    if f.falls_through {
                        FlowOutcome {
                            falls_through: try_catch.falls_through,
                            can_break: try_catch.can_break || f.can_break,
                            can_continue: try_catch.can_continue || f.can_continue,
                        }
                    } else {
                        f
                    }
                }
                None => try_catch,
            }
        }
        _ => FlowOutcome::FALLS_THROUGH,
    }
}

fn block_flow(stmts: &[Stmt]) -> FlowOutcome {
    let mut can_break = false;
    let mut can_continue = false;
    for stmt in stmts {
        let out = stmt_flow(stmt);
        can_break |= out.can_break;
        can_continue |= out.can_continue;
        if !out.falls_through {
            return FlowOutcome {
                falls_through: false,
                can_break,
                can_continue,
            };
        }
    }
    FlowOutcome {
        falls_through: true,
        can_break,
        can_continue,
    }
}

/// Whether running `stmts` never reaches its end normally.
fn always_exits(stmts: &[Stmt]) -> bool {
    !block_flow(stmts).falls_through
}

/// The return type of a function without a written one: `void` without a
/// value, the values' common type, and `T?` when some paths return nothing.
fn infer_return(returns: &[(Type, Span)], out: &mut Vec<Diagnostic>) -> Type {
    let mut result: Option<Type> = None;
    let mut bare = false;
    for (t, span) in returns {
        if *t == Type::Void {
            bare = true;
            continue;
        }
        result = match result {
            None => Some(t.clone()),
            Some(r) => match Type::join(&r, t) {
                Some(j) => Some(j),
                None => {
                    out.push(
                        err(
                            "SELU0338",
                            format!(
                                "this returns {}, but an earlier `return` gives {}",
                                a(t),
                                a(&r)
                            ),
                            span,
                        )
                        .with_help("a function returns one type; write `: T?` or split it in two"),
                    );
                    Some(Type::Error)
                }
            },
        };
    }
    match result {
        None => Type::Void,
        Some(t) if bare => Type::optional(t),
        Some(t) => t,
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Yield types for a pinned-source API iterator triple (not a collection).
pub fn game_iterator(t: &Type) -> Option<&[Type]> {
    match t {
        Type::ApiIterator(items) => Some(items),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn manifest() -> Manifest {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../manifests/fixtures/forever-1.0.0.1000.json");
        selu_manifest::load_manifest(&p).unwrap()
    }

    fn codes(src: &str) -> Vec<String> {
        let p = selu_syntax::parse("t.selu", src).unwrap_or_else(|d| panic!("{}", d.render(src)));
        check(&p, &manifest())
            .iter()
            .map(|d| d.code.to_string())
            .collect()
    }

    /// The source text a diagnostic underlines.
    fn spans(src: &str) -> Vec<String> {
        let p = selu_syntax::parse("t.selu", src).unwrap();
        check(&p, &manifest())
            .iter()
            .map(|d| src[d.span.as_ref().unwrap().range()].to_string())
            .collect()
    }

    #[test]
    fn missing_global_is_named_with_target() {
        let p = selu_syntax::parse("t.selu", "NoSuchGlobal(1);\n").unwrap();
        let diags = check(&p, &manifest());
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "SELU0301");
        assert!(
            diags[0].message.contains("wowf@1.0.0.1000"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn known_global_local_and_method_calls_pass() {
        let src = "function f() { return 1; }\nconst frame = CreateFrame(\"Frame\");\non PLAYER_LOGIN() { print(f()); frame.SetPoint(\"TOP\", UIParent); }\n";
        assert!(codes(src).is_empty(), "{:?}", codes(src));
    }

    #[test]
    fn unknown_event_is_an_error() {
        assert_eq!(codes("on NOT_AN_EVENT() { print(1); }\n"), ["SELU0302"]);
    }

    #[test]
    fn undeclared_reads_are_errors_with_exact_spans() {
        let src = "print(count + 1);\nframe.Show();\n";
        assert_eq!(codes(src), ["SELU0310", "SELU0310"]);
        assert_eq!(spans(src), ["count", "frame"]);
        // Game globals and namespaces from the manifest are declared.
        assert!(codes("const p = UIParent;\nconst t = GameTooltip;\n").is_empty());
    }

    #[test]
    fn block_scoping_and_shadowing() {
        // An inner block may shadow; its name is gone after the block.
        let ok = "const x = 1;\nif (x > 0) { const x = 2; print(x); }\nprint(x);\n";
        assert!(codes(ok).is_empty(), "{:?}", codes(ok));
        let gone = "if (true) { const inner = 1; }\nprint(inner);\n";
        assert_eq!(codes(gone), ["SELU0310"]);
        // A parameter is shadowed by nothing in its own body: redeclaring it
        // is an error, like in TypeScript.
        assert_eq!(
            codes("function f(a) { let a = 2; return a; }\n"),
            ["SELU0312"]
        );
        assert_eq!(codes("let y = 1;\nlet y = 2;\n"), ["SELU0312"]);
        assert_eq!(spans("let y = 1;\nlet y = 2;\n"), ["y"]);
    }

    #[test]
    fn const_and_function_reassignment() {
        assert_eq!(codes("const x = 1;\nx = 2;\n"), ["SELU0311"]);
        assert_eq!(codes("function f() {}\nf = 2;\n"), ["SELU0311"]);
        assert!(codes("let x = 1;\nx = 2;\nfunction g(p) { p = 3; }\n").is_empty());
        // The const in an inner block shadows a let: assigning there fails,
        // assigning the outer one after the block is fine.
        assert_eq!(
            codes("let x = 1;\n{ const x = 2; x = 3; }\nx = 4;\n"),
            ["SELU0311"]
        );
    }

    #[test]
    fn use_before_declaration() {
        assert_eq!(codes("print(x);\nconst x = 1;\n"), ["SELU0313"]);
        assert_eq!(codes("const x = x;\n"), ["SELU0313"]);
        assert_eq!(codes("f();\nfunction f() {}\n"), ["SELU0313"]);
        // In a block, the later inner declaration wins over the outer name.
        assert_eq!(
            codes("const x = 1;\n{ print(x); const x = 2; }\n"),
            ["SELU0313"]
        );
        // Inside a function body the use happens later: fine.
        assert!(
            codes(
                "on PLAYER_LOGIN() { print(later(), limit); }\nfunction later() { return limit; }\nconst limit = 3;\n"
            )
            .is_empty()
        );
        // Recursion.
        assert!(codes("function f(n) { return f(n); }\n").is_empty());
    }

    #[test]
    fn globals_need_global() {
        assert_eq!(codes("Counter = 1;\n"), ["SELU0314"]);
        assert!(codes("global MyAddon_Count = 1;\nMyAddon_Count = 2;\n").is_empty());
        assert!(
            codes("on PLAYER_LOGIN() { MyAddon_Count = MyAddon_Count + 1; }\nglobal MyAddon_Count = 0;\n")
                .is_empty()
        );
        assert_eq!(codes("function f() { global Inner = 1; }\n"), ["SELU0316"]);
        assert_eq!(codes("print = 1;\n"), ["SELU0315"]);
        assert_eq!(codes("global UIParent = 1;\n"), ["SELU0312"]);
    }

    #[test]
    fn global_is_still_a_plain_name() {
        assert!(codes("const global = 1;\nprint(global);\n").is_empty());
    }

    #[test]
    fn truthiness_rule() {
        assert_eq!(codes("const n = 1;\nif (n) {}\n"), ["SELU0328"]);
        assert_eq!(codes("const s = \"a\";\nif (!s) {}\n"), ["SELU0328"]);
        assert!(codes("const n = 1;\nif (n != 0) {}\n").is_empty());
        assert!(codes("let x: number? = null;\nif (x) {}\nif (!x) {}\n").is_empty());
        assert!(codes("const b = true;\nif (b && !b) {}\n").is_empty());
        // Untyped game values are not checked yet.
        assert!(codes("if (UnitHealth(\"player\")) {}\n").is_empty());
    }

    #[test]
    fn narrowed_optional_literal_union_still_compares() {
        assert!(
            codes(
                "type Mode = \"fast\" | \"idle\" | \"hidden\";
function pick(mode: Mode?): number {
  if (mode == \"fast\") { return 1; } else if (mode == \"hidden\") { return 2; }
  return 3;
}
"
            )
            .is_empty()
        );
    }

    #[test]
    fn empty_array_fallback_takes_the_left_type() {
        assert!(
            codes(
                "function f(xs: number[]?): number { const ys = xs ?? []; return ys.length; }
"
            )
            .is_empty()
        );
        assert_eq!(
            codes(
                "const ys = null ?? [];
"
            ),
            ["SELU0351"]
        );
    }

    #[test]
    fn plus_minus_and_comparisons() {
        assert!(codes("const a = 1 + 2;\nconst b = \"x\" + \"y\";\n").is_empty());
        assert_eq!(codes("const a = 1 + \"x\";\n"), ["SELU0323"]);
        assert_eq!(codes("const a = true + true;\n"), ["SELU0323"]);
        assert_eq!(codes("const a = \"x\" - 1;\n"), ["SELU0325"]);
        assert_eq!(codes("const a = -\"x\";\n"), ["SELU0325"]);
        assert_eq!(codes("const a = 1 == \"1\";\n"), ["SELU0326"]);
        assert_eq!(codes("const a = 1 < \"2\";\n"), ["SELU0326"]);
        // Untyped plus a known type takes that type; two untyped can't decide.
        assert!(codes("const t = GetTime() + 1;\n").is_empty());
        assert_eq!(codes("function f(a, b) { return a + b; }\n"), ["SELU0324"]);
        assert!(codes("function f(a: string, b) { return a + b; }\n").is_empty());
    }

    #[test]
    fn triple_equals_is_a_syntax_error_with_fix() {
        let e = selu_syntax::parse("t.selu", "const a = 1 === 1;\n").unwrap_err();
        assert_eq!(e.code, "SELU0109");
        assert_eq!(e.fix.as_deref(), Some("use `==`"));
        let e = selu_syntax::parse("t.selu", "const a = 1 !== 1;\n").unwrap_err();
        assert_eq!(e.fix.as_deref(), Some("use `!=`"));
    }

    #[test]
    fn declarations_and_assignments_are_typed() {
        assert_eq!(codes("let x = 1;\nx = \"a\";\n"), ["SELU0336"]);
        assert_eq!(codes("let x: string = 1;\n"), ["SELU0336"]);
        assert_eq!(codes("let x = null;\n"), ["SELU0321"]);
        assert_eq!(codes("let x;\n"), ["SELU0321"]);
        assert_eq!(codes("let x: number;\n"), ["SELU0322"]);
        assert!(codes("let x: number? = null;\nx = 3;\nx = null;\nlet y: string?;\n").is_empty());
        assert_eq!(codes("const x: Frame = 1;\n"), ["SELU0320"]);
    }

    #[test]
    fn optional_values_need_a_check() {
        // Using a `T?` where a `T` is needed fails until it is narrowed.
        let src = "function f(n: number?) { const m: number = n; return m; }\n";
        assert_eq!(codes(src), ["SELU0336"]);
        let narrowed = [
            "function f(n: number?) { if (n != null) { const m: number = n; } }\n",
            "function f(n: number?) { if (n == null) { return; } const m: number = n; }\n",
            "function f(n: number?) { if (!n) return; const m: number = n; }\n",
            "function f(n: number?) { if (n == null) { } else { const m: number = n; } }\n",
            "function f(n: number?) { if (n != null && n > 2) { } }\n",
            "function f(n: number?) { if (n == null || n > 2) { } }\n",
            "function f(n: number?) { const m: number = n ?? 0; }\n",
        ];
        for src in narrowed {
            assert!(codes(src).is_empty(), "{src}: {:?}", codes(src));
        }
        // An assignment that may be null undoes the narrowing.
        assert_eq!(
            codes("function f(n: number?) { if (n != null) { n = null; const m: number = n; } }\n"),
            ["SELU0336"]
        );
        assert_eq!(
            codes("function f(n: number?) { if (n == null || n > 2) { } return n > 1; }\n"),
            ["SELU0326"]
        );
        // `&&` with a `T?` is a condition, not a boolean value.
        assert_eq!(
            codes("function f(n: number?, b: boolean) { const c = n && b; }\n"),
            ["SELU0327"]
        );
        assert!(codes("function f(n: number?, b: boolean) { if (n && b) {} }\n").is_empty());
        assert_eq!(
            codes("const s: string? = null;\nprint(s.x);\n"),
            ["SELU0331"]
        );
        assert_eq!(codes("const n = 1;\nprint(n.x);\n"), ["SELU0330"]);
        assert_eq!(
            codes("const n: number? = 1;\nconst m = n ?? \"x\";\n"),
            ["SELU0339"]
        );
        let warn = codes("const n = 1;\nconst m = n ?? 2;\n");
        assert_eq!(warn, ["SELU0329"]);
    }

    #[test]
    fn functions_are_typed() {
        // Inferred return types.
        assert!(codes("function f() { return 1; }\nconst x: number = f();\n").is_empty());
        assert_eq!(
            codes(
                "function f(b: boolean) { if (b) return 1; return; }\nconst x: number = f(true);\n"
            ),
            ["SELU0336"]
        );
        assert_eq!(
            codes("function f(b: boolean) { if (b) return 1; return \"x\"; }\n"),
            ["SELU0338"]
        );
        assert_eq!(codes("function f(): string { return 1; }\n"), ["SELU0337"]);
        // Arity and argument types.
        assert_eq!(codes("function f(a: number) {}\nf();\n"), ["SELU0334"]);
        assert_eq!(codes("function f(a: number) {}\nf(\"x\");\n"), ["SELU0335"]);
        assert_eq!(codes("const n = 1;\nn();\n"), ["SELU0333"]);
        // Void has no value.
        assert_eq!(codes("function f() {}\nconst x = f();\n"), ["SELU0332"]);
        assert_eq!(codes("return 1;\n"), ["SELU0317"]);
        // Event parameters get their types from the manifest.
        assert_eq!(
            codes("on UNIT_HEALTH(unit) { const n: number = unit; }\n"),
            ["SELU0336"]
        );
    }

    #[test]
    fn named_import_without_context_has_path_span() {
        let source = "import { a } from \"./other\";";
        let program = selu_syntax::parse("test.selu", source).unwrap();
        let diagnostics = check(&program, &manifest());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "SELU0400");
        let span = diagnostics[0].span.as_ref().unwrap();
        assert_eq!(&source[span.start..span.end], "\"./other\"");
    }

    #[test]
    fn missing_return_exhaustiveness_control_flow() {
        // Missing return on empty body, partial branch, and non-infinite loops.
        let rejected = [
            "function f(): number {}\n",
            "function f(b: boolean): number { if (b) { return 1; } }\n",
            "function f(x: \"a\" | \"b\"): number { if (x == \"a\") { return 1; } }\n",
            "function f(b: boolean): number? { if (b) { return 1; } }\n",
            "function f(): unknown {}\n",
            "function f(b: boolean): number { while (b) { return 1; } }\n",
            "function f(xs: number[]): number { for (const x of xs) { return x; } }\n",
            "function f(n: number): number { for (let i = 0; i < n; i++) { return i; } }\n",
            "function f(b: boolean): number { while (true) { if (b) { break; } return 1; } }\n",
            "function f(b: boolean): number { for (;;) { if (b) { break; } return 1; } }\n",
            "function f(b: boolean): number { do { if (b) { continue; } return 1; } while (false); }\n",
            "function f(): number { try { return 1; } catch (e) { print(e.message); } }\n",
            "function f(): number { try { print(1); } catch (e) { return 2; } }\n",
            "function f(): number { try { print(1); } finally { print(2); } }\n",
            "function f(b: boolean): number { while (true) { try { return 1; } finally { if (b) { break; } } } }\n",
            "function f(): number { if (false) { return 1; } }\n",
            "function f(): number { function inner(): number { return 1; } }\n",
            "class C { m(b: boolean): number { if (b) { return 1; } } }\n",
            "class C { static s(): string {} }\n",
            "const f = (b: boolean): number => { if (b) { return 1; } };\n",
            "const f: (b: boolean) => number = (b) => { if (b) { return 1; } };\n",
            "const f = function(b: boolean): string { if (b) { return \"ok\"; } };\n",
            "type Count = number; function f(): Count {}\n",
        ];
        for src in rejected {
            assert_eq!(codes(src), ["SELU0378"], "expected SELU0378 for:\n{src}");
        }

        // Exhaustive control flow, void/unannotated functions, and expression arrows pass.
        let accepted = [
            "function f(): void {}\n",
            "type VoidCb = () => void; const cb: VoidCb = () => {};\n",
            "function f(b: boolean) { if (b) { return 1; } }\n",
            "function f(): number { return 1; }\n",
            "function f(): number { return 1; print(2); }\n",
            "function f(): number { throw new Error(\"boom\"); }\n",
            "function f(b: boolean): number { if (b) { return 1; } else { return 2; } }\n",
            "function f(b: boolean): number { if (b) { return 1; } else { throw new Error(\"no\"); } }\n",
            "function f(b: boolean): number { if (b) { return 1; } return 2; }\n",
            "function f(b: boolean): number? { if (b) { return 1; } return null; }\n",
            "function f(b: boolean): number? { if (b) { return 1; } return; }\n",
            "function f(): number { if (true) { return 1; } }\n",
            "function f(): number { if (false) { print(1); } else { return 2; } }\n",
            "function f(b: boolean): number { while (true) { if (b) { return 1; } } }\n",
            "function f(b: boolean): number { for (;;) { if (b) { return 1; } } }\n",
            "function f(): number { while (true) { for (let i = 0; i < 3; i++) { break; } return 1; } }\n",
            "function f(): number { while (true) { return 1; break; } }\n",
            "function f(): number { do { return 1; } while (false); }\n",
            "function f(b: boolean): number { do { if (b) { continue; } return 1; } while (true); }\n",
            "function f(): number { try { return 1; } catch (e) { return 2; } }\n",
            "function f(): number { try { return 1; } catch (e) { throw e; } }\n",
            "function f(): number { try { return 1; } finally { print(\"clean\"); } }\n",
            "function f(): number { try { print(1); } finally { return 2; } }\n",
            "function f(): number { try { print(1); } catch (e) { print(e.message); } finally { return 3; } }\n",
            "function f(): number { while (true) { try { break; } finally { return 1; } } }\n",
            "function f(): number { { return 1; } }\n",
            "class C { constructor() {} m(): void {} ok(b: boolean): number { if (b) { return 1; } return 2; } }\n",
            "const f = (n: number): number => n + 1;\n",
            "const f: (n: number) => void = (n) => { print(n); };\n",
            "const f: (n: number) => number = (n) => { return n; };\n",
            "on PLAYER_LOGIN() { print(1); }\n",
        ];
        for src in accepted {
            assert!(
                codes(src).is_empty(),
                "expected no diagnostics for:\n{src}\ngot: {:?}",
                codes(src)
            );
        }

        // Nested function error stays scoped to the inner function; span points at return type.
        let nested = "function outer(): number { function inner(): string {} return 1; }\n";
        let program = selu_syntax::parse("test.selu", nested).unwrap();
        let diagnostics = check(&program, &manifest());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "SELU0378");
        let span = diagnostics[0].span.as_ref().unwrap();
        assert_eq!(&nested[span.start..span.end], "string");

        // Error-typed return annotation does not cascade SELU0378.
        assert_eq!(codes("function f(): MissingType {}\n"), ["SELU0320"]);
    }
}
