//! The types the checker knows (SPEC-V1 2.1), and the table of expression
//! types it hands to the lowering.

use selu_diagnostics::{Diagnostic, Span};
use selu_syntax::{ExprId, TypeExpr, TypeExprKind};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

#[derive(Debug, Clone)]
pub struct ApiSignature {
    pub name: String,
    pub parameters: Vec<String>,
    pub target: String,
}
#[derive(Debug, Clone, Default)]
pub struct ApiOrigin(pub Option<ApiSignature>);
impl PartialEq for ApiOrigin {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Default)]
pub struct ApiSemantics {
    /// A generic function's type parameters, as the opaque slots its
    /// signature uses (`function f<T>(x: T): T`); calls infer them.
    pub type_params: Vec<String>,
    pub untyped_return_tail: bool,
    pub typed_return_tail: Option<Box<Type>>,
    pub frame_factory: bool,
    pub animation_factory: bool,
    pub date_factory: bool,
    pub pool_factory: bool,
    pub script_callbacks: BTreeMap<String, Type>,
    pub opaque_inputs: BTreeMap<usize, Type>,
    pub native_callback: bool,
    pub pure_callback: bool,
    pub table_operation: Option<String>,
    pub secret_results: Vec<bool>,
    pub protected: bool,
    pub widget_protected: bool,
    pub dynamic_protected: bool,
    pub accepts_secrets: bool,
    pub plain_result: bool,
    /// The call returns one repeating value (`StrideIndex = 1`, for example
    /// `GetRegions()`): its results are collected into an array.
    pub packed_results: bool,
    pub overloads: Vec<Type>,
}
impl PartialEq for ApiSemantics {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(Clone)]
pub enum ShapeBody {
    Definition(std::sync::Arc<std::sync::OnceLock<Type>>),
    Reference(std::sync::Weak<std::sync::OnceLock<Type>>),
}
#[derive(Debug, Clone)]
pub struct NamedShape {
    pub(crate) key: String,
    body: ShapeBody,
}
impl NamedShape {
    pub(crate) fn new(key: String) -> Self {
        Self {
            key,
            body: ShapeBody::Definition(Default::default()),
        }
    }
    pub(crate) fn reference(&self) -> Self {
        Self {
            key: self.key.clone(),
            body: match &self.body {
                ShapeBody::Definition(a) => ShapeBody::Reference(std::sync::Arc::downgrade(a)),
                ShapeBody::Reference(w) => ShapeBody::Reference(w.clone()),
            },
        }
    }
    pub(crate) fn get(&self) -> Option<Type> {
        match &self.body {
            ShapeBody::Definition(a) => a.get().cloned(),
            ShapeBody::Reference(w) => w.upgrade().and_then(|a| a.get().cloned()),
        }
    }
    pub(crate) fn set(&self, t: Type) {
        if let ShapeBody::Definition(a) = &self.body {
            let _ = a.set(t);
        }
    }
}

impl std::fmt::Debug for ShapeBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NamedShape")
    }
}
impl PartialEq for NamedShape {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
// Function is the largest variant, as before; sharing class member maps
// behind an Arc only made the second-largest variant smaller.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Union(Vec<Type>),
    StringLiteral(String),
    NumberLiteral(String),
    BooleanLiteral(bool),
    Unknown,
    /// An unsourced native payload. Its slot identity authorizes round trips,
    /// not concrete reads; only runtime narrowing establishes a scalar type.
    Opaque(String),
    Named(String, NamedShape),
    /// Nominal identity, base identities, and the checked instance member shape.
    Class(String, Vec<String>, std::sync::Arc<BTreeMap<String, Type>>),
    ClassObject(String),
    Widget(String, Vec<String>),
    ApiOpaque(String, Vec<Type>),
    ApiIterator(Vec<Type>),
    Number,
    String,
    Boolean,
    /// The type of the `null` literal itself.
    Null,
    /// `T?`: a `T` or `null`.
    Optional(Box<Type>),
    /// Closed historical repair input: T | string | number | boolean.
    /// T must be a closed table shape; table members require a typeof guard.
    SavedRepair(Box<Type>),
    Secret(Box<Type>),
    /// `T[]`: a 0-based array without holes, a Lua sequence.
    Array(Box<Type>),
    /// `[A, B]`; also what a call with several results returns.
    Tuple(Vec<Type>),
    /// `{ a: T; b?: U }`: optional fields are stored as `T?`.
    Object(BTreeMap<String, Type>),
    Map(Box<Type>, Box<Type>),
    Set(Box<Type>),
    /// `WeakMap<K, V>`: a `Map` whose table has weak keys (`__mode = "k"`).
    WeakMap(Box<Type>, Box<Type>),
    Function {
        multiple_results: bool,
        unspecified_callback: bool,
        api: ApiOrigin,
        api_semantics: ApiSemantics,
        params: Vec<Type>,
        ret: Box<Type>,
        required: usize,
        rest: Option<Box<Type>>,
    },
    /// What a function without a value returns.
    Void,
    /// `a && b` or `a || b` with a `T?` operand: fine as a condition, but its
    /// value isn't a boolean in Lua, so it can't be stored or passed.
    Cond,
    /// A value whose type nobody wrote down yet: names-only API values and
    /// parameters without a type.
    /// Internal only; it is never checked. See ARCHITECTURE.md.
    Untyped,
    /// An expression that already produced an error; suppresses follow-ups.
    Error,
}

impl Type {
    /// An uncertain registration may invoke the callback with arbitrary values.
    /// Keep the boundary, while discarding receiver/scalar/arity promises.
    pub(crate) fn uncertain_callback(&self) -> Type {
        let mut result = self.clone();
        if let Type::Function {
            params,
            required,
            rest,
            ..
        } = &mut result
        {
            let opaque = Type::optional(Type::Opaque("UnprovenScriptArgument".into()));
            for parameter in params {
                *parameter = opaque.clone();
            }
            *required = 0;
            *rest = Some(Box::new(opaque));
        }
        result
    }

    fn has_script_boundaries(&self) -> bool {
        matches!(self, Type::Function { api_semantics, .. } if !api_semantics.script_callbacks.is_empty())
    }

    pub(crate) fn contains_opaque(&self) -> bool {
        fn visit(t: &Type, seen: &mut std::collections::HashSet<String>) -> bool {
            match t {
                Type::Opaque(_) => true,
                Type::ApiOpaque(name, _) if name == "SeluOpaqueTable" => true,
                Type::Named(_, shape) if seen.insert(shape.key.clone()) => {
                    shape.get().is_some_and(|t| visit(&t, seen))
                }
                Type::Optional(t)
                | Type::Secret(t)
                | Type::SavedRepair(t)
                | Type::Array(t)
                | Type::Set(t) => visit(t, seen),
                Type::Union(ts)
                | Type::Tuple(ts)
                | Type::ApiIterator(ts)
                | Type::ApiOpaque(_, ts) => ts.iter().any(|t| visit(t, seen)),
                Type::Object(fs) => fs.values().any(|t| visit(t, seen)),
                Type::Class(_, _, fs) => fs.values().any(|t| visit(t, seen)),
                Type::Map(k, v) | Type::WeakMap(k, v) => visit(k, seen) || visit(v, seen),
                Type::Function {
                    params,
                    ret,
                    rest,
                    api_semantics,
                    ..
                } => {
                    params.iter().any(|t| visit(t, seen))
                        || visit(ret, seen)
                        || rest.as_deref().is_some_and(|t| visit(t, seen))
                        || api_semantics
                            .script_callbacks
                            .values()
                            .any(|t| visit(t, seen))
                }
                _ => false,
            }
        }
        visit(self, &mut Default::default())
    }
    /// Runtime alternatives, resolving nested aliases and optional wrappers.
    pub(crate) fn members(&self) -> Vec<Type> {
        // Another addon's value keeps its foreign identity (its reads and
        // calls stay checked).
        if crate::foreign::is_foreign(self) {
            return vec![self.clone()];
        }
        match crate::shape_of(self) {
            Type::Union(ts) => ts.iter().flat_map(Type::members).collect(),
            Type::Optional(t) => t.members().into_iter().chain([Type::Null]).collect(),
            Type::SavedRepair(t) => t
                .members()
                .into_iter()
                .chain([Type::String, Type::Number, Type::Boolean])
                .collect(),
            t => vec![t],
        }
    }
    pub(crate) fn union(ts: Vec<Type>) -> Type {
        let mut members: Vec<Type> = Vec::new();
        for t in ts.into_iter().flat_map(|t| t.members()) {
            if let Some(index) = members.iter().position(|existing| existing == &t) {
                if members[index].has_script_boundaries() || t.has_script_boundaries() {
                    members[index] = Type::join(&members[index], &t).unwrap_or_else(|| t.clone());
                }
            } else {
                members.push(t);
            }
        }
        if members.len() == 1 {
            members.remove(0)
        } else {
            Type::Union(members)
        }
    }

    pub(crate) fn operand_type(&self) -> Type {
        match crate::shape_of(self) {
            Type::StringLiteral(_) => Type::String,
            Type::NumberLiteral(_) => Type::Number,
            Type::BooleanLiteral(_) => Type::Boolean,
            Type::Union(ts) if !ts.is_empty() => {
                let first = ts[0].operand_type();
                if ts.iter().all(|t| t.operand_type() == first) {
                    first
                } else {
                    self.clone()
                }
            }
            t => t,
        }
    }

    pub(crate) fn result_convention_matches(&self, other: &Type) -> bool {
        let a = crate::shape_of(self);
        let b = crate::shape_of(other);
        match (&a, &b) {
            (
                Type::Function {
                    multiple_results: a,
                    ..
                },
                Type::Function {
                    multiple_results: b,
                    unspecified_callback,
                    ..
                },
            ) => *unspecified_callback || a == b,
            _ => true,
        }
    }

    pub fn secret(t: Type) -> Type {
        if matches!(t, Type::Error | Type::Secret(_)) {
            t
        } else {
            Type::Secret(Box::new(t))
        }
    }
    pub fn optional(t: Type) -> Type {
        if t.is_optional() {
            return t;
        }
        if let Type::Secret(inner) = t {
            return Type::Secret(Box::new(Type::optional(*inner)));
        }
        match t {
            Type::Optional(_) | Type::Untyped | Type::Error => t,
            Type::Null => Type::Null,
            t => Type::Optional(Box::new(t)),
        }
    }

    /// The `T` of a `T?` (and `T` itself otherwise).
    pub fn non_null(&self) -> Type {
        crate::aliases::non_null_of(self)
    }

    /// The same type, treating unknown parts as matching anything.
    pub fn same(&self, other: &Type) -> bool {
        self.is_open()
            || other.is_open()
            || (self.assignable_to(other) && other.assignable_to(self))
    }

    /// Types the checker can't say anything about.
    pub fn is_open(&self) -> bool {
        matches!(crate::shape_of(self), Type::Untyped | Type::Error)
    }

    pub fn is_optional(&self) -> bool {
        match crate::aliases::shape_of(self) {
            Type::Optional(_) | Type::Null => true,
            Type::Secret(t) => t.is_optional(),
            Type::Union(ts) => ts.iter().any(Type::is_optional),
            _ => false,
        }
    }

    /// Whether a value of type `self` may be stored where `to` is expected.
    pub fn assignable_to(&self, to: &Type) -> bool {
        self.assignable_seen(to, &mut std::collections::HashSet::new())
    }
    fn assignable_seen(
        &self,
        to: &Type,
        seen: &mut std::collections::HashSet<(String, String)>,
    ) -> bool {
        // An advisory/untyped boundary must not erase a checked opaque slot,
        // including one carried inside an inferred object or collection.
        if matches!(crate::shape_of(to), Type::Unknown | Type::Untyped) && self.contains_opaque() {
            return false;
        }
        if matches!(self, Type::Function { .. })
            && matches!(
                to,
                Type::Function {
                    unspecified_callback: true,
                    ..
                }
            )
        {
            return true;
        }
        if matches!(to, Type::Unknown | Type::Untyped)
            && crate::restrictions::secret_inner(self).is_some()
        {
            return false;
        }
        if matches!(to, Type::Unknown) {
            return true;
        }
        if let (Type::Named(_, a), Type::Named(_, b)) = (self, to)
            && a.key == b.key
        {
            return true;
        }
        // Another addon's table or function stays a foreign value: its reads
        // and calls stay checked, so it fits only its own foreign type (or
        // `unknown`), never a Selu type of the same shape.
        if crate::foreign::is_foreign(self) {
            return match to {
                Type::Optional(inner) => self.assignable_seen(inner, seen),
                Type::Union(ts) => ts.iter().any(|t| self.assignable_seen(t, &mut seen.clone())),
                Type::Untyped => true,
                _ => false,
            };
        }
        if let Type::Named(_, t) = self {
            let key = (t.key.clone(), crate::aliases::identity_key(to));
            if !seen.insert(key.clone()) {
                return true;
            }
            let result = t.get().is_some_and(|t| t.assignable_seen(to, seen));
            seen.remove(&key);
            return result;
        }
        if let Type::Named(_, t) = to {
            if t.key.starts_with("@selu_closed:")
                && let (Type::Object(actual), Some(Type::Object(fields))) =
                    (crate::shape_of(self), t.get())
                && actual.keys().any(|key| !fields.contains_key(key))
            {
                return false;
            }
            let key = (
                crate::aliases::identity_key(self),
                format!("target:{}", t.key),
            );
            if !seen.insert(key.clone()) {
                return true;
            }
            let result = t.get().is_some_and(|t| self.assignable_seen(&t, seen));
            seen.remove(&key);
            return result;
        }
        if self.is_open() || to.is_open() || self == to {
            return true;
        }
        match (self, to) {
            (Type::NumberLiteral(a), Type::NumberLiteral(b)) => a
                .parse::<f64>()
                .ok()
                .zip(b.parse::<f64>().ok())
                .is_some_and(|(a, b)| a == b),
            (Type::Class(have, bases, _), Type::Class(name, _, _)) => {
                have == name || bases.contains(name)
            }
            (Type::Class(_, _, have), Type::Object(want)) => want.iter().all(|(k, w)| {
                !matches!(w.non_null(), Type::Function { .. })
                    && match have.get(k) {
                        Some(h) => {
                            h.assignable_seen(w, &mut seen.clone())
                                && w.assignable_seen(h, &mut seen.clone())
                        }
                        None => false,
                    }
            }),
            (Type::Union(ts), target) => ts
                .iter()
                .all(|t| t.assignable_seen(target, &mut seen.clone())),
            (Type::ApiOpaque(_, members), target) if !members.is_empty() => {
                members.iter().all(|t| t.assignable_seen(target, seen))
            }
            (source, Type::ApiOpaque(_, members)) if !members.is_empty() => {
                members.iter().any(|t| source.assignable_seen(t, seen))
            }
            // A target written as a template (`box: WowScrollBoxList`) also
            // needs the source to carry that template, directly or through
            // the templates it inherits (`@has:` lists that closure).
            (Type::Widget(a, bases), Type::Widget(b, wanted)) => {
                (a == b || bases.contains(b))
                    && wanted
                        .iter()
                        .filter_map(|tag| tag.strip_prefix("@template:"))
                        .all(|template| {
                            bases.iter().any(|tag| {
                                tag.strip_prefix("@has:") == Some(template)
                                    || tag.strip_prefix("@template:") == Some(template)
                            })
                        })
            }
            (Type::Secret(a), Type::Optional(b)) => {
                Type::Secret(a.clone()).assignable_seen(b, seen)
            }
            (Type::Secret(a), Type::Secret(b)) => a.assignable_seen(b, seen),
            (Type::Secret(_), _) => false,
            (t, Type::Secret(b)) => t.assignable_seen(b, seen),
            (Type::Null, Type::Optional(_)) => true,
            (Type::Optional(a), Type::Optional(b)) => a.assignable_seen(b, seen),
            (t, Type::Optional(inner)) => t.assignable_seen(inner, seen),
            (Type::StringLiteral(_), Type::String)
            | (Type::NumberLiteral(_), Type::Number)
            | (Type::BooleanLiteral(_), Type::Boolean) => true,
            (Type::Optional(inner), Type::Union(_)) => {
                inner.assignable_seen(to, &mut seen.clone())
                    && Type::Null.assignable_seen(to, &mut seen.clone())
            }
            (source, Type::Union(ts)) => ts
                .iter()
                .any(|t| source.assignable_seen(t, &mut seen.clone())),
            (Type::Opaque(a), Type::Opaque(b)) => a == b,
            // Native payload inputs accept ordinary values, but different
            // opaque slots are not interchangeable without runtime evidence.
            (Type::Opaque(_), _) => false,
            (Type::SavedRepair(a), Type::SavedRepair(b)) => a.assignable_seen(b, seen),
            (Type::SavedRepair(_), _) => false,
            (Type::Number | Type::String | Type::Boolean, Type::SavedRepair(_)) => true,
            (source, Type::SavedRepair(table)) => source.assignable_seen(table, seen),
            // Arrays and tables are mutable, so their element types must
            // match exactly (`number[]` is not a `number?[]`).
            (Type::Array(a), Type::Array(b)) | (Type::Set(a), Type::Set(b)) => {
                a.assignable_seen(b, seen) && b.assignable_seen(a, seen)
            }
            (Type::Map(k1, v1), Type::Map(k2, v2))
            | (Type::WeakMap(k1, v1), Type::WeakMap(k2, v2)) => {
                k1.assignable_seen(k2, seen)
                    && k2.assignable_seen(k1, seen)
                    && v1.assignable_seen(v2, seen)
                    && v2.assignable_seen(v1, seen)
            }
            (Type::Tuple(a), Type::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.assignable_seen(y, seen))
            }
            // Existing writable views must expose compatible writes both ways.
            // Fresh literals acquire absent optional fields contextually;
            // erased aliases cannot safely recover hidden writable fields.
            (Type::Object(have), Type::Object(want)) => {
                want.iter().all(|(k, w)| match have.get(k) {
                    Some(h) => {
                        h.assignable_seen(w, &mut seen.clone())
                            && w.assignable_seen(h, &mut seen.clone())
                    }
                    None => false,
                })
            }
            (
                Type::Function {
                    params,
                    ret,
                    required,
                    rest,
                    ..
                },
                Type::Function {
                    params: to_params,
                    ret: to_ret,
                    required: to_required,
                    rest: to_rest,
                    ..
                },
            ) => {
                if matches!(to, Type::Function { api_semantics, .. } if api_semantics.native_callback)
                {
                    return self.result_convention_matches(to)
                        && (*required <= *to_required
                            || params
                                .iter()
                                .take(*required)
                                .skip(*to_required)
                                .all(|p| Type::Null.assignable_seen(p, seen)))
                        && params.iter().enumerate().all(|(i, p)| {
                            to_params
                                .get(i)
                                .or(to_rest.as_deref())
                                .is_none_or(|value| value.assignable_seen(p, seen))
                        })
                        && rest.as_deref().is_none_or(|p| {
                            to_params
                                .iter()
                                .skip(params.len())
                                .all(|value| value.assignable_seen(p, seen))
                                && to_rest
                                    .as_deref()
                                    .is_none_or(|value| value.assignable_seen(p, seen))
                        })
                        && (ret.assignable_seen(to_ret, seen) || **to_ret == Type::Void);
                }
                self.result_convention_matches(to)
                    && required <= to_required
                    && (rest.is_some() || (to_rest.is_none() && params.len() >= to_params.len()))
                    && to_params.iter().enumerate().all(|(i, a)| {
                        params
                            .get(i)
                            .or(rest.as_deref())
                            .is_some_and(|b| a.assignable_seen(b, seen))
                    })
                    && to_rest.as_deref().is_none_or(|a| {
                        params
                            .iter()
                            .skip(to_params.len())
                            .all(|b| a.assignable_seen(b, seen))
                            && rest.as_deref().is_some_and(|b| a.assignable_seen(b, seen))
                    })
                    && (ret.assignable_seen(to_ret, seen) || **to_ret == Type::Void)
            }
            _ => false,
        }
    }

    /// The narrowest type both `a` and `b` fit in, if there is one.
    pub fn join(a: &Type, b: &Type) -> Option<Type> {
        if a.is_open() || b.is_open() {
            if a.contains_opaque()
                || b.contains_opaque()
                || a.has_script_boundaries()
                || b.has_script_boundaries()
            {
                return Some(Type::union(vec![a.clone(), b.clone()]));
            }
            if !matches!(crate::shape_of(a), Type::Error)
                && !matches!(crate::shape_of(b), Type::Error)
                && (crate::restrictions::secret_inner(a).is_some()
                    || crate::restrictions::secret_inner(b).is_some())
            {
                return Some(Type::secret(Type::Untyped));
            }
            return Some(Type::Untyped);
        }
        // A conditional function value may select either API. Preserve the
        // strictest runtime policy even though policy is identity-neutral.
        let policy = |mut ty: Type| {
            if let (Type::Widget(_, left), Type::Widget(_, right), Type::Widget(_, result)) =
                (a, b, &mut ty)
                && !(left.iter().any(|b| b == "@selu_plain")
                    && right.iter().any(|b| b == "@selu_plain"))
            {
                result.retain(|b| b != "@selu_plain");
            }
            if let (Type::Widget(_, left), Type::Widget(_, right), Type::Widget(_, result)) =
                (a, b, &mut ty)
            {
                for marker in left
                    .iter()
                    .chain(right)
                    .filter(|s| s.starts_with("@family:"))
                {
                    if !result.contains(marker) {
                        result.push(marker.clone());
                    }
                }
            }
            if let (
                Type::Function {
                    api_semantics: left,
                    ..
                },
                Type::Function {
                    api_semantics: right,
                    ..
                },
                Type::Function {
                    api_semantics: result,
                    ..
                },
            ) = (a, b, &mut ty)
            {
                result.protected = left.protected || right.protected;
                result.widget_protected = left.widget_protected || right.widget_protected;
                result.dynamic_protected = left.dynamic_protected || right.dynamic_protected;
                result.accepts_secrets = left.accepts_secrets && right.accepts_secrets;
                result.plain_result = left.plain_result && right.plain_result;
                result.packed_results = left.packed_results && right.packed_results;
                result.frame_factory = left.frame_factory && right.frame_factory;
                result.animation_factory = left.animation_factory && right.animation_factory;
                result.date_factory = left.date_factory && right.date_factory;
                result.pool_factory = left.pool_factory && right.pool_factory;
                result.native_callback = left.native_callback && right.native_callback;
                result.pure_callback = left.pure_callback && right.pure_callback;
                if left.table_operation != right.table_operation {
                    result.table_operation = None;
                }
                if left.typed_return_tail != right.typed_return_tail {
                    result.typed_return_tail = None;
                }
                result.script_callbacks = left
                    .script_callbacks
                    .iter()
                    .chain(right.script_callbacks.iter())
                    .map(|(name, callback)| {
                        let bound = if left.script_callbacks.get(name)
                            == right.script_callbacks.get(name)
                        {
                            callback.clone()
                        } else {
                            callback.uncertain_callback()
                        };
                        (name.clone(), bound)
                    })
                    .collect();
                result
                    .opaque_inputs
                    .retain(|index, ty| right.opaque_inputs.get(index) == Some(ty));
                let count = left.secret_results.len().max(right.secret_results.len());
                result.secret_results = (0..count)
                    .map(|i| {
                        left.secret_results.get(i) == Some(&true)
                            || right.secret_results.get(i) == Some(&true)
                    })
                    .collect();
            }
            ty
        };
        if b.assignable_to(a) {
            return Some(policy(a.clone()));
        }
        if a.assignable_to(b) {
            return Some(policy(b.clone()));
        }
        match (a, b) {
            (Type::Null, t) | (t, Type::Null) => Some(Type::optional(t.clone())),
            (Type::Optional(x), y) | (y, Type::Optional(x)) => Type::join(x, y).map(Type::optional),
            // A union that kept its `null` member after narrowing
            // (`"a" | "b" | null`) joins like the optional of the rest.
            (Type::Union(ts), y) | (y, Type::Union(ts)) if ts.contains(&Type::Null) => {
                let rest = Type::union(ts.iter().filter(|t| **t != Type::Null).cloned().collect());
                Type::join(&rest, y).map(Type::optional)
            }
            (Type::Widget(w1, b1), Type::Widget(w2, b2))
                if w1 == w2 || b1.contains(w2) || b2.contains(w1) =>
            {
                let (widget, base_list) = if w1 == w2 || b2.contains(w1) {
                    (w1.clone(), b1)
                } else {
                    (w2.clone(), b2)
                };
                let mut merged: Vec<String> = base_list
                    .iter()
                    .filter(|s| !s.starts_with('@'))
                    .cloned()
                    .collect();
                if b1.iter().any(|s| s == "@selu_plain") && b2.iter().any(|s| s == "@selu_plain") {
                    merged.push("@selu_plain".into());
                }
                for tag in b1.iter().filter(|s| {
                    s.starts_with("@global:")
                        || s.starts_with("@element:")
                        || s.starts_with("@path:")
                        || s.starts_with("@list:")
                }) {
                    if b2.contains(tag) {
                        merged.push(tag.clone());
                    }
                }
                let has1: std::collections::HashSet<&str> =
                    b1.iter().filter_map(|s| s.strip_prefix("@has:")).collect();
                let has2: std::collections::HashSet<&str> =
                    b2.iter().filter_map(|s| s.strip_prefix("@has:")).collect();
                let common_has: Vec<&str> = b1
                    .iter()
                    .filter_map(|s| s.strip_prefix("@has:"))
                    .filter(|h| has2.contains(h))
                    .collect();
                let mut added_template = false;
                for t in b1.iter().filter_map(|s| s.strip_prefix("@template:")) {
                    if has2.contains(t) {
                        let tag = format!("@template:{t}");
                        if !merged.contains(&tag) {
                            merged.push(tag);
                            added_template = true;
                        }
                    }
                }
                for t in b2.iter().filter_map(|s| s.strip_prefix("@template:")) {
                    if has1.contains(t) {
                        let tag = format!("@template:{t}");
                        if !merged.contains(&tag) {
                            merged.push(tag);
                            added_template = true;
                        }
                    }
                }
                if !added_template {
                    for h in common_has.iter().rev() {
                        merged.push(format!("@template:{h}"));
                    }
                }
                for h in common_has {
                    merged.push(format!("@has:{h}"));
                }
                Some(policy(Type::Widget(widget, merged)))
            }
            _ => None,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Class(n, _, _)
            | Type::ClassObject(n)
            | Type::Widget(n, _)
            | Type::ApiOpaque(n, _) => {
                write!(f, "{}", n.split('@').next().unwrap_or(n))
            }
            Type::ApiIterator(_) => write!(f, "API iterator"),
            Type::Unknown => write!(f, "unknown"),
            Type::Opaque(slot) => match crate::generics::param_name(slot) {
                Some(name) => write!(f, "{name}"),
                None => write!(f, "opaque<{slot}>"),
            },
            Type::Named(n, _) => write!(f, "{n}"),
            Type::Number => write!(f, "number"),
            Type::String => write!(f, "string"),
            Type::Boolean => write!(f, "boolean"),
            Type::Null => write!(f, "null"),
            Type::Optional(t) => write!(f, "{t}?"),
            Type::StringLiteral(s) => write!(f, "{s:?}"),
            Type::NumberLiteral(s) => f.write_str(s),
            Type::BooleanLiteral(b) => write!(f, "{b}"),
            Type::Union(ts) => {
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" | ")?;
                    }
                    write!(f, "{t}")?;
                }
                Ok(())
            }
            Type::SavedRepair(t) => write!(f, "SavedRepair<{t}>"),
            Type::Secret(t) => write!(f, "Secret<{t}>"),
            Type::Array(t) => write!(f, "{t}[]"),
            Type::Tuple(ts) => {
                let ts: Vec<String> = ts.iter().map(|t| t.to_string()).collect();
                write!(f, "[{}]", ts.join(", "))
            }
            Type::Object(fields) => {
                let fs: Vec<String> = fields.iter().map(|(k, t)| format!("{k}: {t}")).collect();
                write!(f, "{{ {} }}", fs.join("; "))
            }
            Type::Map(k, v) => write!(f, "Map<{k}, {v}>"),
            Type::Set(t) => write!(f, "Set<{t}>"),
            Type::WeakMap(k, v) => write!(f, "WeakMap<{k}, {v}>"),
            Type::Function {
                params,
                ret,
                required,
                rest,
                ..
            } => {
                let mut ps: Vec<String> = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        if i >= *required {
                            format!("{p} = ...")
                        } else {
                            p.to_string()
                        }
                    })
                    .collect();
                if let Some(t) = rest {
                    ps.push(format!("...{t}[]"));
                }
                write!(f, "({}) => {ret}", ps.join(", "))
            }
            Type::Void => write!(f, "void"),
            Type::Cond => write!(f, "condition"),
            Type::Untyped | Type::Error => write!(f, "unknown"),
        }
    }
}

/// Resolves a written type. Unknown names are reported (SELU0320) and
/// become `Error`, so one typo gives one message.
pub fn resolve(t: &TypeExpr, out: &mut Vec<Diagnostic>) -> Type {
    resolve_classes(t, out, &HashMap::new())
}

pub fn resolve_classes(
    t: &TypeExpr,
    out: &mut Vec<Diagnostic>,
    classes: &HashMap<String, Type>,
) -> Type {
    match &t.kind {
        TypeExprKind::StringLiteral(s) => Type::StringLiteral(s.clone()),
        TypeExprKind::NumberLiteral(s) => Type::NumberLiteral(s.clone()),
        TypeExprKind::BooleanLiteral(b) => Type::BooleanLiteral(*b),
        TypeExprKind::Union(ts) => Type::Union(
            ts.iter()
                .map(|t| resolve_classes(t, out, classes))
                .collect(),
        ),
        TypeExprKind::Optional(inner) => Type::optional(resolve_classes(inner, out, classes)),
        TypeExprKind::Array(inner) => Type::Array(Box::new(resolve_classes(inner, out, classes))),
        TypeExprKind::Tuple(items) => Type::Tuple(
            items
                .iter()
                .map(|i| resolve_classes(i, out, classes))
                .collect(),
        ),
        TypeExprKind::Object(fields) => Type::Object(
            fields
                .iter()
                .map(|f| {
                    let t = resolve_classes(&f.ty, out, classes);
                    (
                        f.name.clone(),
                        if f.optional { Type::optional(t) } else { t },
                    )
                })
                .collect(),
        ),
        TypeExprKind::Function { params, ret, rest } => {
            let mut fixed: Vec<Type> = params
                .iter()
                .map(|p| resolve_classes(p, out, classes))
                .collect();
            let rest = if *rest {
                let last = fixed.pop().expect("a rest type has a parameter");
                Some(Box::new(match crate::aliases::shape_of(&last) {
                    Type::Array(t) if !t.is_optional() => *t,
                    _ => {
                        out.push(
                            Diagnostic::error(
                                "SELU0370",
                                "A rest parameter needs an array type with non-null elements.",
                            )
                            .with_span(params.last().unwrap().span.clone())
                            .with_help("write `...xs: T[]` with a non-null T"),
                        );
                        Type::Error
                    }
                }))
            } else {
                None
            };
            Type::Function {
                multiple_results: false,
                unspecified_callback: false,
                api: Default::default(),
                api_semantics: Default::default(),
                required: fixed.len(),
                rest,
                params: fixed,
                ret: Box::new(if is_void(ret) {
                    Type::Void
                } else {
                    resolve_classes(ret, out, classes)
                }),
            }
        }
        TypeExprKind::Named { name, args } => {
            let args: Vec<Type> = args
                .iter()
                .map(|a| resolve_classes(a, out, classes))
                .collect();
            if args.is_empty()
                && let Some(t) = classes.get(name)
            {
                return t.clone();
            }
            named(name, args, &t.span, out)
        }
    }
}

/// `void` is only meaningful as a return type.
pub fn is_void(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Named { name, args } if name == "void" && args.is_empty())
}

fn named(name: &str, mut args: Vec<Type>, span: &Span, out: &mut Vec<Diagnostic>) -> Type {
    let want = match name {
        "Error" | "unknown" | "number" | "string" | "boolean" | "null" => 0,
        "Set" | "Secret" | "SavedRepair" => 1,
        "Map" | "WeakMap" => 2,
        _ => {
            out.push(
                Diagnostic::error("SELU0320", format!("unknown type `{name}`"))
                    .with_span(span.clone())
                    .with_help("known types are `number`, `string`, `boolean`, `T?`, `T[]`, `[A, B]`, `{ a: T }`, `Map<K, V>`, `Set<T>`, `WeakMap<K, V>` and function types `(a: A) => R`"),
            );
            return Type::Error;
        }
    };
    if args.len() != want {
        out.push(
            Diagnostic::error(
                "SELU0319",
                format!(
                    "`{name}` takes {want} type argument{}, not {}",
                    if want == 1 { "" } else { "s" },
                    args.len()
                ),
            )
            .with_span(span.clone()),
        );
        return Type::Error;
    }
    let mut next = || Box::new(args.remove(0));
    match name {
        "Error" => crate::errors::error_type(),
        "unknown" => Type::Unknown,
        "number" => Type::Number,
        "string" => Type::String,
        "boolean" => Type::Boolean,
        "null" => Type::Null,
        "Secret" => Type::secret(*next()),
        "SavedRepair" => {
            let table = next();
            if !crate::saved::closed_schema(&table, 0)
                || !matches!(
                    crate::shape_of(&table),
                    Type::Object(_) | Type::Array(_) | Type::Map(..)
                )
            {
                out.push(
                    Diagnostic::error(
                        "SELU0901",
                        "SavedRepair requires a closed serializable table shape",
                    )
                    .with_span(span.clone()),
                );
                Type::Error
            } else {
                Type::SavedRepair(table)
            }
        }
        "Set" => Type::Set(next()),
        "Map" => Type::Map(next(), next()),
        _ => Type::WeakMap(next(), next()),
    }
}

/// A parameter type as a manifest writes it (`string`, `number`...).
/// Anything else stays untyped until manifests carry full types.
pub fn manifest_type(name: &str) -> Type {
    match name {
        "number" => Type::Number,
        "string" => Type::String,
        "boolean" => Type::Boolean,
        _ => Type::Untyped,
    }
}

/// Resolves a type without reporting errors (for placeholders).
pub fn resolve_quiet(t: &TypeExpr) -> Type {
    resolve(t, &mut Vec::new())
}

/// The type of every checked expression, by expression id. The lowering
/// uses it to pick the Lua operator (`+` or `..`) and similar choices.
#[derive(Debug, Clone, Default)]
pub struct TypeTable {
    pub(crate) saved_adoptions: std::collections::HashSet<String>,
    pub saved_contexts: HashMap<usize, Type>,
    pub(crate) saved_parameters: std::collections::HashSet<usize>,
    pub saved_schemas: HashMap<usize, Type>,
    pub saved_readers: HashMap<usize, Type>,
    pub(crate) named_roots: Vec<NamedShape>,
    types: HashMap<ExprId, std::sync::Arc<Type>>,
    stable: std::collections::HashSet<ExprId>,
    frame_families: std::collections::HashSet<ExprId>,
    addon_names: std::collections::HashSet<ExprId>,
    addon_globals: HashMap<ExprId, crate::boundary::AddonGlobal>,
    addon_fields: std::collections::HashSet<ExprId>,
    unknown_fields: std::collections::HashSet<ExprId>,
    foreign_globals: Vec<crate::foreign::ForeignGlobal>,
    foreign_reads: HashMap<ExprId, crate::foreign::ForeignRead>,
    foreign_calls: HashMap<ExprId, crate::foreign::ForeignCall>,
    selu_api: Option<crate::foreign::SeluApi>,
    method_calls: std::collections::HashSet<ExprId>,
    single_values: std::collections::HashSet<ExprId>,
    game_types: std::collections::HashSet<ExprId>,
    api_receivers: std::collections::HashSet<ExprId>,
    builtin_calls: std::collections::HashSet<ExprId>,
    /// `hook(SomeMixin, "Method", ...)` calls (by callee id): always a game hook.
    mixin_hooks: std::collections::HashSet<ExprId>,
    pub(crate) origin_paths: HashMap<ExprId, crate::access_paths::AccessPath>,
    pub(crate) origin_initializers: HashMap<crate::access_paths::AccessPath, selu_syntax::Expr>,
}

impl TypeTable {
    pub(crate) fn origin_path(
        &self,
        e: &selu_syntax::Expr,
    ) -> Option<crate::access_paths::AccessPath> {
        use crate::access_paths::{AccessPath, Root, Step};
        if let selu_syntax::ExprKind::Member { object, name } = &e.kind {
            match self.get(object.id) {
                Some(Type::Class(key, _, _)) => {
                    return Some(AccessPath {
                        root: Root::Receiver(key.clone(), false),
                        steps: vec![Step::Field(name.clone())],
                    });
                }
                Some(Type::ClassObject(key)) => {
                    return Some(AccessPath {
                        root: Root::Receiver(key.clone(), true),
                        steps: vec![Step::Field(name.clone())],
                    });
                }
                _ => {}
            }
        }
        self.origin_paths.get(&e.id).cloned()
    }
    pub(crate) fn mark_builtin_call(&mut self, id: ExprId) {
        self.builtin_calls.insert(id);
    }
    pub(crate) fn is_builtin_call(&self, id: ExprId) -> bool {
        self.builtin_calls.contains(&id)
    }
    pub(crate) fn mark_mixin_hook(&mut self, id: ExprId) {
        self.mixin_hooks.insert(id);
    }
    pub(crate) fn is_mixin_hook(&self, id: ExprId) -> bool {
        self.mixin_hooks.contains(&id)
    }
    pub(crate) fn mark_api_receiver(&mut self, id: ExprId) {
        self.api_receivers.insert(id);
    }
    pub(crate) fn is_game_receiver(&self, id: ExprId) -> bool {
        self.game_types.contains(&id) || self.api_receivers.contains(&id)
    }

    pub fn mark_frame_family(&mut self, id: ExprId) {
        self.frame_families.insert(id);
    }
    /// `addonName()`: the built addon's folder name, from the WoW loader.
    pub fn mark_addon_name(&mut self, id: ExprId) {
        self.addon_names.insert(id);
    }
    pub fn is_addon_name(&self, id: ExprId) -> bool {
        self.addon_names.contains(&id)
    }
    pub fn uses_addon_name(&self) -> bool {
        !self.addon_names.is_empty()
    }
    pub(crate) fn mark_addon_global(&mut self, id: ExprId, read: crate::boundary::AddonGlobal) {
        self.addon_globals.insert(id, read);
    }
    /// `addon("Name").global("Global")` at this expression.
    pub fn addon_global(&self, id: ExprId) -> Option<&crate::boundary::AddonGlobal> {
        self.addon_globals.get(&id)
    }
    /// The other addons this module reads, for the TOC's OptionalDeps.
    pub fn optional_deps(&self) -> std::collections::BTreeSet<String> {
        self.addon_globals
            .values()
            .map(|r| r.addon.clone())
            .chain(self.foreign_globals.iter().map(|g| g.addon.clone()))
            .collect()
    }
    pub(crate) fn mark_foreign_global(&mut self, global: crate::foreign::ForeignGlobal) {
        self.foreign_globals.push(global);
    }
    /// The globals a declared addon's module reads (`addons/<Name>.selu`).
    pub fn foreign_globals(&self) -> &[crate::foreign::ForeignGlobal] {
        &self.foreign_globals
    }
    pub(crate) fn mark_foreign_read(&mut self, id: ExprId, read: crate::foreign::ForeignRead) {
        self.foreign_reads.insert(id, read);
    }
    /// A checked field read of another addon's table at this member expression.
    pub fn foreign_read(&self, id: ExprId) -> Option<&crate::foreign::ForeignRead> {
        self.foreign_reads.get(&id)
    }
    pub(crate) fn mark_foreign_call(&mut self, id: ExprId, call: crate::foreign::ForeignCall) {
        self.foreign_calls.insert(id, call);
    }
    /// A protected call into another addon at this call expression.
    pub fn foreign_call(&self, id: ExprId) -> Option<&crate::foreign::ForeignCall> {
        self.foreign_calls.get(&id)
    }
    pub(crate) fn set_selu_api(&mut self, api: crate::foreign::SeluApi) {
        self.selu_api = Some(api);
    }
    /// What this module publishes with `export addon { ... }`.
    pub fn selu_api(&self) -> Option<&crate::foreign::SeluApi> {
        self.selu_api.as_ref()
    }
    /// Whether this module needs the declared-addon runtime checks.
    pub fn uses_foreign(&self) -> bool {
        !self.foreign_globals.is_empty() || !self.foreign_reads.is_empty() || !self.foreign_calls.is_empty()
    }
    pub(crate) fn mark_addon_field(&mut self, id: ExprId) {
        self.addon_fields.insert(id);
    }
    /// `addonFields(frame).field` at this member expression.
    pub fn is_addon_field(&self, id: ExprId) -> bool {
        self.addon_fields.contains(&id)
    }
    pub(crate) fn mark_unknown_field(&mut self, id: ExprId) {
        self.unknown_fields.insert(id);
    }
    /// `value.field` on an unknown value at this member expression.
    pub fn is_unknown_field(&self, id: ExprId) -> bool {
        self.unknown_fields.contains(&id)
    }
    /// Whether this module needs the protected field-read helpers.
    pub fn uses_boundary_reads(&self) -> bool {
        !self.addon_fields.is_empty() || !self.unknown_fields.is_empty()
    }
    pub fn is_frame_family(&self, id: ExprId) -> bool {
        self.frame_families.contains(&id)
    }
    pub fn mark_single_value(&mut self, id: ExprId) {
        self.single_values.insert(id);
    }
    pub fn is_single_value(&self, id: ExprId) -> bool {
        self.single_values.contains(&id)
    }
    /// Marks a callee that refers to a declared instance method, including inherited methods.
    pub fn mark_method_call(&mut self, id: ExprId) {
        self.method_calls.insert(id);
    }
    /// Whether this callee needs the implicit instance receiver in Lua.
    pub fn is_method_call(&self, id: ExprId) -> bool {
        self.method_calls.contains(&id)
    }

    pub fn set(&mut self, id: ExprId, t: Type) {
        if crate::taint::is_game_type(&t) {
            self.game_types.insert(id);
        } else {
            self.game_types.remove(&id);
        }
        // Another addon's value keeps its foreign identity: reads and calls
        // on it stay checked.
        let stored = if crate::foreign::is_foreign(&t) {
            t
        } else {
            crate::aliases::shape_of(&t)
        };
        self.types.insert(id, std::sync::Arc::new(stored));
    }
    pub fn get(&self, id: ExprId) -> Option<&Type> {
        self.types.get(&id).map(std::sync::Arc::as_ref)
    }
    pub fn is_string(&self, id: ExprId) -> bool {
        self.get(id)
            .is_some_and(|t| t.operand_type() == Type::String)
    }
    /// Marks a name use whose value can't change while the program runs: a
    /// `const`, a function declaration, or a game global (Selu code can't
    /// replace those, SELU0315).
    pub fn mark_stable(&mut self, id: ExprId) {
        self.stable.insert(id);
    }
    /// See [`TypeTable::mark_stable`]. The lowering reads such a name again
    /// instead of copying it into a temporary to keep the evaluation order.
    pub fn is_stable(&self, id: ExprId) -> bool {
        self.stable.contains(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignability_and_join() {
        let num_opt = Type::optional(Type::Number);
        assert!(Type::Number.assignable_to(&num_opt));
        assert!(Type::Null.assignable_to(&num_opt));
        assert!(!num_opt.assignable_to(&Type::Number));
        assert!(!Type::String.assignable_to(&Type::Number));
        assert!(Type::Untyped.assignable_to(&Type::Number));
        assert_eq!(
            Type::join(&Type::Number, &Type::Null),
            Some(num_opt.clone())
        );
        assert_eq!(Type::join(&num_opt, &Type::Number), Some(num_opt));
        assert_eq!(Type::join(&Type::Number, &Type::String), None);
        let ty = |src: &str| {
            let p = selu_syntax::parse("t.selu", &format!("let x: {src};")).unwrap();
            match &p.stmts[0].kind {
                selu_syntax::StmtKind::VarDecl { ty: Some(t), .. } => resolve_quiet(t),
                _ => unreachable!(),
            }
        };
        let show = |src: &str| ty(src).to_string();
        assert_eq!(show("string?"), "string?");
        assert_eq!(show("number[]?"), "number[]?");
        assert_eq!(show("Map<string, number[]>"), "Map<string, number[]>");
        assert_eq!(
            show("{ a: number; b?: string }"),
            "{ a: number; b: string? }"
        );
        assert_eq!(show("(a: number) => void"), "(number) => void");
        assert_eq!(show("[string, boolean]"), "[string, boolean]");
        assert_eq!(show("Frame"), "unknown");
        // An existing view may hide an incompatible c field. Optional writable
        // fields can be added by a fresh literal context, not by alias conversion.
        assert!(!ty("{ a: number; b: string }").assignable_to(&ty("{ a: number; c?: boolean }")));
        assert!(
            ty("{ a: number; b: string; c?: boolean }")
                .assignable_to(&ty("{ a: number; c?: boolean }"))
        );
        assert!(!ty("{ value: string }").assignable_to(&ty("{ value: string | number }")));
        assert!(!ty("{ a: number }").assignable_to(&ty("{ a: number; b: string }")));
        assert!(!ty("number[]").assignable_to(&ty("number?[]")));
    }
}
