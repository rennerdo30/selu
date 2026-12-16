//! Closed manifest-backed numbered frame lookups.
use crate::{Ctx, Type, err};
use selu_syntax::{Expr, ExprKind};
impl Ctx<'_> {
    pub(crate) fn frame_family(&mut self, e: &Expr, callee: &Expr, args: &[Expr]) -> Option<Type> {
        if !matches!(&callee.kind, ExprKind::Ident(n) if n == "frameFamily" && self.lookup(n).is_none())
        {
            return None;
        }
        self.types.mark_frame_family(e.id);
        for a in args {
            self.expr(a);
        }
        if !(2..=3).contains(&args.len()) {
            self.out.push(err(
                "SELU0646",
                "frameFamily expects a family, index and optional suffix",
                &e.span,
            ));
            return Some(Type::Error);
        }
        let ExprKind::Str(prefix) = &args[0].kind else {
            self.out.push(err(
                "SELU0642",
                "frame family must be a string literal",
                &args[0].span,
            ));
            return Some(Type::Error);
        };
        let suffix = if args.len() == 3 {
            let ExprKind::Str(s) = &args[2].kind else {
                self.out.push(err(
                    "SELU0642",
                    "frame suffix must be a string literal",
                    &args[2].span,
                ));
                return Some(Type::Error);
            };
            s.as_str()
        } else {
            ""
        };
        if self.types.get(args[1].id) != Some(&Type::Number) {
            self.out.push(err(
                "SELU0643",
                "frame index must be a number",
                &args[1].span,
            ));
        }
        let mut result = None;
        for m in self.availability.manifests() {
            let Some(f) = m
                .frame_families
                .iter()
                .find(|f| f.prefix == *prefix && f.suffix == suffix)
            else {
                let code = if m.frame_families.iter().any(|f| f.prefix == *prefix) {
                    "SELU0641"
                } else if self
                    .availability
                    .manifests()
                    .iter()
                    .any(|t| t.frame_families.iter().any(|f| f.prefix == *prefix))
                {
                    "SELU0644"
                } else {
                    "SELU0640"
                };
                self.out.push(err(
                    code,
                    format!(
                        "unknown frame family or suffix `{prefix}...{suffix}` on {}",
                        m.target_string()
                    ),
                    &e.span,
                ));
                continue;
            };
            let literal = match &args[1].kind {
                ExprKind::Number(n) => n.parse::<f64>().ok(),
                ExprKind::Unary { op, expr } if op == "-" => match &expr.kind {
                    ExprKind::Number(n) => n.parse::<f64>().ok().map(|n| -n),
                    _ => None,
                },
                _ => None,
            };
            if literal.is_some_and(|n| {
                n < f.min_index as f64 || n > f.max_index as f64 || n.fract() != 0.0
            }) {
                self.out.push(err(
                    "SELU0645",
                    format!(
                        "frame index outside {}..{} on {}",
                        f.min_index,
                        f.max_index,
                        m.target_string()
                    ),
                    &args[1].span,
                ));
            }
            let mut ty = crate::api::named(m, &f.widget, 0);
            if let Type::Widget(_, bases) = &mut ty {
                bases.push(format!("@family:{prefix}\t{suffix}"));
                let mut common: Option<Vec<&str>> = None;
                for i in f.min_index..=f.max_index {
                    let member = format!("{prefix}{i}{suffix}");
                    let found = if std::ptr::eq(m, self.manifest) {
                        self.index.globals.get(&member).map(|&idx| &m.globals[idx])
                    } else {
                        m.globals.iter().find(|g| g.name == member)
                    };
                    let Some(g) = found else {
                        continue;
                    };
                    match &mut common {
                        None => common = Some(g.templates.iter().map(String::as_str).collect()),
                        Some(list) => list.retain(|t| g.templates.iter().any(|u| u == t)),
                    }
                }
                if let Some(templates) = common {
                    for t in templates {
                        bases.push(format!("@template:{t}"));
                    }
                    crate::frames::tag_template_closure(m, bases);
                }
            }
            result = Some(match result {
                None => ty,
                Some(old) if old == ty => old,
                Some(Type::Widget(w1, b1)) if matches!(&ty, Type::Widget(w2, _) if w1 == *w2) => {
                    let Type::Widget(_, b2) = ty else {
                        unreachable!()
                    };
                    let has1: std::collections::HashSet<&str> =
                        b1.iter().filter_map(|s| s.strip_prefix("@has:")).collect();
                    let has2: std::collections::HashSet<&str> =
                        b2.iter().filter_map(|s| s.strip_prefix("@has:")).collect();
                    let common_has: Vec<&str> = b1
                        .iter()
                        .filter_map(|s| s.strip_prefix("@has:"))
                        .filter(|h| has2.contains(h))
                        .collect();
                    let mut merged: Vec<String> = b1
                        .iter()
                        .filter(|s| !s.starts_with("@template:") && !s.starts_with("@has:"))
                        .cloned()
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
                    Type::Widget(w1, merged)
                }
                Some(_) => {
                    self.out.push(err(
                        "SELU0647",
                        "frame widget types differ between targets",
                        &e.span,
                    ));
                    Type::Error
                }
            });
        }
        Some(Type::optional(result.unwrap_or(Type::Error)))
    }
}
