mod analyze;

use std::collections::{BTreeSet, HashMap, HashSet};

use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::{Expr, ExprKind, Pat};
use rustc_span::Span;

use korsai::wire::{CanonicalKey, CrateFacts, RawLockSection, WireLock, WireSection, WireSpan};

use self::analyze::{ACQUIRING, BEHIND_A_REFERENCE, Blocker, Callees, Lock, LockParam, Outcome};
use crate::paths;
use crate::walk::{Call, Collector, Cx};

/// Acquisitions of standard library locks in production code, and the code under each guard.
#[derive(Default)]
pub struct LockSections {
    sections: Vec<RawLockSection>,
    known: Callees,
    /// Sections of a lock that the function has as a parameter, by their place in `sections`.
    by_param: Vec<(LockParam, usize)>,
    passes: Vec<Pass>,
    /// Parameters that do more than take a guard.
    leaked: HashSet<LockParam>,
    /// How often production code names a function.
    named: HashMap<LocalDefId, usize>,
    /// Whether some code has no type information, so `named` may miss a caller.
    has_untyped: bool,
}

/// A call that lends the lock of a field to a function of the crate: `read(&self.state)`.
struct Pass {
    to: LockParam,
    field: DefId,
    /// What to report when the function is not all that happens to the lock there.
    unseen: RawLockSection,
}

impl LockSections {
    fn push(&mut self, cx: &mut Cx<'_, '_>, span: Span, outcome: Outcome) {
        let param = match outcome.lock {
            Lock::Param(param) => Some(param),
            Lock::Field { .. } | Lock::Opaque(_) => None,
        };
        if let Some(section) = section(cx, span, outcome) {
            if let Some(param) = param {
                self.by_param.push((param, self.sections.len()));
            }
            self.sections.push(section);
        }
    }

    /// Gives the sections of a private function that takes a lock by reference the field that
    /// every one of its callers lends it. Where that is not one field, or the function does
    /// more with the lock than take its guard, the lock counts as passed on.
    fn resolve_params(&mut self) {
        for pass in &self.passes {
            let same: Vec<&Pass> = self.passes.iter().filter(|p| p.to == pass.to).collect();
            let followed = !self.has_untyped
                && !self.leaked.contains(&pass.to)
                && self.named.get(&pass.to.function) == Some(&same.len())
                && same.iter().all(|other| other.field == pass.field);
            if !followed {
                self.sections.push(pass.unseen.clone());
                continue;
            }
            for &(_, at) in self.by_param.iter().filter(|(param, _)| *param == pass.to) {
                self.sections[at].lock = pass.unseen.lock.clone();
            }
        }
    }

    fn unseen(&mut self, cx: &mut Cx<'_, '_>, span: Span, reason: &str, lock: Lock) {
        self.push(cx, span, unseen(span, reason, lock));
    }
}

fn unseen(span: Span, reason: &str, lock: Lock) -> Outcome {
    Outcome {
        lock,
        unwrapped: None,
        scope: None,
        blocker: Some(Blocker {
            reason: reason.to_owned(),
            span,
        }),
        callees: Vec::new(),
        overflow: None,
    }
}

fn section(cx: &mut Cx<'_, '_>, span: Span, outcome: Outcome) -> Option<RawLockSection> {
    let site = cx.position(span)?;
    let same_file = |cx: &mut Cx<'_, '_>, span: Span| {
        cx.position(span)
            .filter(|other| other.file == site.file)
            .map(|other| WireSpan {
                line: other.line,
                column: other.column,
                end: other.end,
            })
    };
    let unwrapped_at = outcome.unwrapped.and_then(|span| same_file(cx, span));
    let scope = outcome.scope.and_then(|lock_scope| {
        let from = same_file(cx, lock_scope.start)?;
        let to = same_file(cx, lock_scope.end)?;
        Some(WireSpan {
            line: from.line,
            column: from.column,
            end: to.end,
        })
    });
    let mut blocker = outcome.blocker;
    if blocker.is_none() && outcome.scope.is_some() && scope.is_none() {
        blocker = Some(Blocker {
            reason: "the code under the guard is spread over several files".to_owned(),
            span,
        });
    }
    let mut callees = BTreeSet::new();
    for def_id in outcome.callees {
        match cx.keys.key_for_def(def_id) {
            Some(key) => {
                callees.insert(key);
            }
            None if blocker.is_none() => {
                blocker = Some(Blocker {
                    reason: "a callee that has no key".to_owned(),
                    span,
                });
            }
            None => {}
        }
    }
    let callees: Vec<CanonicalKey> = callees.into_iter().collect();
    let lock = match outcome.lock {
        Lock::Field { field, name, data } => match cx.keys.key_for_def(field) {
            Some(field) => WireLock::Field { field, name, data },
            None => WireLock::Opaque {
                reason: "the field of the lock has no key".to_owned(),
            },
        },
        Lock::Param(_) => WireLock::Opaque {
            reason: BEHIND_A_REFERENCE.to_owned(),
        },
        Lock::Opaque(reason) => WireLock::Opaque { reason },
    };
    let verdict = match blocker {
        None => WireSection::Clean { callees },
        Some(blocker) => WireSection::Unknown {
            at: cx.position(blocker.span).map_or_else(
                || format!("{}:{}", site.file, site.line),
                |at| format!("{}:{}", at.file, at.line),
            ),
            reason: blocker.reason,
            callees,
        },
    };
    let overflow = outcome.overflow.and_then(|span| cx.position(span));
    Some(RawLockSection {
        file: site.file.clone(),
        line: site.line,
        column: site.column,
        end: site.end,
        module: cx.scope.module(),
        holder: cx.scope.holder(),
        lock,
        unwrapped_at,
        scope,
        verdict,
        overflow: overflow.map(|at| format!("{}:{}", at.file, at.line)),
    })
}

impl<'tcx> Collector<'tcx> for LockSections {
    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        if cx.scope.is_test() || !paths::matches(cx.tcx, call.def_id, &ACQUIRING) {
            return;
        }
        let span = call.span.to(call.expr.span);
        let Some(typeck) = cx.scope.typeck_of(call.expr.hir_id) else {
            self.unseen(
                cx,
                span,
                "the acquisition has no type information",
                Lock::Opaque("the acquisition has no type information".to_owned()),
            );
            return;
        };
        let outcome = analyze::acquisition(cx.tcx, cx.keys, typeck, &mut self.known, call.expr);
        self.push(cx, span, outcome);
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        if cx.scope.is_test()
            || !matches!(
                expr.kind,
                ExprKind::Field(..)
                    | ExprKind::Path(_)
                    | ExprKind::Call(..)
                    | ExprKind::MethodCall(..)
            )
        {
            return;
        }
        let Some(typeck) = cx.scope.typeck_of(expr.hir_id) else {
            self.has_untyped = true;
            return;
        };
        if let Some(function) = analyze::named_function(typeck, expr) {
            *self.named.entry(function).or_default() += 1;
        }
        self.leaked
            .extend(analyze::leaked_param(cx.tcx, typeck, expr));
        if !analyze::escapes(cx.tcx, typeck, expr) {
            return;
        }
        let lock = analyze::identity(cx.tcx, cx.keys, typeck, expr);
        let Lock::Field { field, .. } = lock else {
            return;
        };
        let reason = "the lock is used other than by taking its guard: its address is taken, or it is moved or passed on";
        match analyze::passed_to(cx.tcx, typeck, expr) {
            Some(to) => {
                if let Some(unseen) = section(cx, expr.span, unseen(expr.span, reason, lock)) {
                    self.passes.push(Pass { to, field, unseen });
                }
            }
            None => self.unseen(cx, expr.span, reason, lock),
        }
    }

    fn pat(&mut self, cx: &mut Cx<'_, 'tcx>, pat: &'tcx Pat<'tcx>) {
        if cx.scope.is_test() {
            return;
        }
        let Some(typeck) = cx.scope.typeck_of(pat.hir_id) else {
            return;
        };
        for lock in analyze::bound_locks(cx.tcx, cx.keys, typeck, pat) {
            if matches!(lock, Lock::Field { .. }) {
                self.unseen(
                    cx,
                    pat.span,
                    "the lock is bound by a pattern, not reached through its field",
                    lock,
                );
            }
        }
    }

    fn finish(mut self: Box<Self>, facts: &mut CrateFacts) {
        self.resolve_params();
        facts.lock_sections = self.sections;
    }
}
