//! Functions that move the work they are given off the async executor, as
//! `fn run_on_thread(work: impl FnOnce() + Send + 'static) { thread::spawn(work); }` does, and
//! the code that others hand to such functions. Which functions do is only known for the whole
//! workspace, as one can hand its work on to a function of another crate.

use std::collections::{BTreeSet, HashMap, HashSet};

use rustc_hir::def::{DefKind, Res};
use rustc_hir::{Expr, ExprKind, HirId, PatKind, QPath, Stmt, StmtKind};
use rustc_middle::ty::{self, Ty};

use korsai::wire::{CanonicalKey, CrateFacts, RawHandedCode, RawOffloadParam};

use crate::blocking;
use crate::walk::{Call, Collector, Cx, FnOwner, Function};

type Param = (CanonicalKey, u32);

/// What a closure or a parameter is an argument for.
#[derive(Clone)]
enum Taker {
    /// A call that is known to run it off the executor.
    Offload,
    Workspace(Param),
}

/// A parameter that can hold work, and what its function does with it.
struct Work {
    param: Param,
    /// Whether every use so far hands it on.
    handed_on: bool,
    used: bool,
    /// The parameters of workspace functions it goes to, beside the known offloads.
    to: BTreeSet<Param>,
}

#[derive(Default)]
pub struct Offloads {
    works: Vec<Work>,
    /// The bindings that hold a parameter of `works`: its own, and those it moves to.
    bindings: HashMap<HirId, usize>,
    /// Closures and parameters that are arguments of such calls.
    arguments: HashMap<HirId, Taker>,
    /// Initializers that only move a parameter to another binding.
    moves: HashSet<HirId>,
    /// By the closure or path.
    handed: Vec<(HirId, RawHandedCode)>,
}

impl<'tcx> Collector<'tcx> for Offloads {
    fn function(&mut self, cx: &mut Cx<'_, 'tcx>, function: &Function<'_, 'tcx>) {
        // An implementation can replace the body that a trait provides.
        if function.owner == FnOwner::Trait {
            return;
        }
        let Some(key) = function.key else {
            return;
        };
        let signature = cx.tcx.fn_sig(function.def_id).instantiate_identity();
        let inputs = signature.skip_normalization().skip_binder().inputs();
        for ((index, param), &ty) in (0..).zip(function.body.params).zip(inputs) {
            if let PatKind::Binding(_, binding, _, None) = param.pat.kind
                && can_hold_work(ty)
            {
                self.bindings.insert(binding, self.works.len());
                self.works.push(Work {
                    param: (key.clone(), index),
                    handed_on: true,
                    used: false,
                    to: BTreeSet::new(),
                });
            }
        }
    }

    /// `let work = work;`, which is also how the body of an `async fn` takes its parameters.
    fn stmt(&mut self, cx: &mut Cx<'_, 'tcx>, stmt: &'tcx Stmt<'tcx>) {
        // An item in a closure can run outside it.
        if matches!(stmt.kind, StmtKind::Item(_)) {
            for around in cx.tcx.hir_parent_id_iter(stmt.hir_id) {
                for (code, handed) in &mut self.handed {
                    if *code == around
                        && let Some(item) = cx.position(stmt.span)
                    {
                        handed.items.push(((item.line, item.column), item.end));
                    }
                }
            }
        }
        if let StmtKind::Let(local) = stmt.kind
            && let PatKind::Binding(_, binding, _, None) = local.pat.kind
            && let Some(init) = local.init
            && let Some(&work) = local_of(init).and_then(|from| self.bindings.get(&from))
        {
            self.bindings.insert(binding, work);
            self.moves.insert(init.hir_id);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        // The walk does not come to the callee of `work()`.
        let named = match expr.kind {
            ExprKind::Call(callee, _) => callee,
            _ => expr,
        };
        let Some(&work) = local_of(named).and_then(|local| self.bindings.get(&local)) else {
            return;
        };
        if self.moves.contains(&expr.hir_id) {
            return;
        }
        let argument = self.enclosing_argument(cx, expr.hir_id);
        let Some(work) = self.works.get_mut(work) else {
            return;
        };
        work.used = true;
        match argument {
            Some(Taker::Offload) => {}
            Some(Taker::Workspace(param)) => {
                work.to.insert(param);
            }
            None => work.handed_on = false,
        }
    }

    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        // Inside an argument of a known offload everything runs off the executor already.
        if cx.scope.in_offload()
            || cx.scope.is_test()
            || cx.sites.written_by_another_package(call.span)
        {
            return;
        }
        if is_offload(cx, call) {
            for arg in call.args {
                let arg = unboxed(cx, arg);
                // Not `spawn(work())`, which runs `work` before the call.
                if matches!(arg.kind, ExprKind::Closure(_) | ExprKind::Path(_)) {
                    self.arguments.insert(arg.hir_id, Taker::Offload);
                }
            }
            return;
        }
        let Some(callee) = cx.keys.key_for_def(call.def_id) else {
            return;
        };
        for (index, arg) in (u32::from(call.receiver.is_some())..).zip(call.args) {
            let arg = unboxed(cx, arg);
            let is_code = match arg.kind {
                ExprKind::Closure(_) => true,
                ExprKind::Path(QPath::Resolved(_, path)) => {
                    matches!(path.res, Res::Def(DefKind::Fn | DefKind::AssocFn, _))
                }
                _ => false,
            };
            if is_code {
                self.hand(cx, arg, &callee, index);
            }
            if is_code || local_of(arg).is_some_and(|local| self.bindings.contains_key(&local)) {
                let taker = Taker::Workspace((callee.clone(), index));
                self.arguments.insert(arg.hir_id, taker);
            }
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.offload_params = self
            .works
            .into_iter()
            .filter(|work| work.used && work.handed_on)
            .map(|work| RawOffloadParam {
                function: work.param.0,
                index: work.param.1,
                to: work.to.into_iter().collect(),
            })
            .collect();
        facts.handed_code = self.handed.into_iter().map(|(_, code)| code).collect();
    }
}

impl Offloads {
    fn hand(&mut self, cx: &mut Cx<'_, '_>, code: &Expr<'_>, callee: &CanonicalKey, index: u32) {
        if let Some(site) = cx.position(code.span) {
            let handed = RawHandedCode {
                file: site.file,
                start: (site.line, site.column),
                end: site.end,
                items: Vec::new(),
                callee: callee.clone(),
                index,
            };
            self.handed.push((code.hir_id, handed));
        }
    }

    /// What `id`, or the innermost closure around it, is an argument for. `work()` in
    /// `spawn(work())` is none: it runs before the call.
    fn enclosing_argument(&self, cx: &Cx<'_, '_>, id: HirId) -> Option<Taker> {
        std::iter::once(id)
            .chain(cx.tcx.hir_parent_id_iter(id))
            .take_while(|at| at.owner == id.owner)
            .find_map(|at| self.arguments.get(&at))
            .cloned()
    }
}

/// `work` of `Box::new(work)` and `Box::pin(work)`.
fn unboxed<'tcx>(cx: &Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    if let ExprKind::Call(callee, [inner]) = expr.kind
        && let ExprKind::Path(qpath) = &callee.kind
        && let Some(typeck) = cx.scope.typeck_of(callee.hir_id)
        && let Some(def_id) = typeck.qpath_res(qpath, callee.hir_id).opt_def_id()
        && matches!(cx.tcx.item_name(def_id).as_str(), "new" | "pin")
        && let Some(owner) = cx.tcx.inherent_impl_of_assoc(def_id)
        && cx
            .tcx
            .type_of(owner)
            .instantiate_identity()
            .skip_normalization()
            .is_box()
    {
        return inner;
    }
    expr
}

fn is_offload<'tcx>(cx: &Cx<'_, 'tcx>, call: &Call<'tcx>) -> bool {
    blocking::is_blocking_offload(cx.tcx, call.def_id, cx.models)
        || matches!(call.expr.kind, ExprKind::MethodCall(_, receiver, ..)
        if cx.scope.typeck_of(receiver.hir_id).is_some_and(|typeck| {
            blocking::is_io_pool_spawn(cx.tcx, call.def_id, typeck.expr_ty(receiver))
        }))
}

fn local_of(expr: &Expr<'_>) -> Option<HirId> {
    match expr.kind {
        ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
            Res::Local(local) => Some(local),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a value of type `ty` can be a closure or a future: a type parameter (`impl FnOnce()`
/// too), a function pointer, or a box.
fn can_hold_work(ty: Ty<'_>) -> bool {
    matches!(ty.kind(), ty::Param(_) | ty::FnPtr(..))
        || ty.is_box()
        || matches!(ty.kind(), ty::Adt(adt, args) if adt.is_pin() && args.types().any(Ty::is_box))
}
