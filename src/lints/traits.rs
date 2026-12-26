use std::collections::{BTreeMap, HashMap, HashSet};

use super::report::{counted, item_display, legit};
use super::{Diagnostic, Lint, Location};
use crate::facts::{
    BoundKind, BoundSite, GenericParam, InstanceArg, ItemFlags, ItemId, ItemKind, NodeId, Program,
    TestInstance, TyArg,
};
use crate::settings::{SelfScope, SingleImplTraitOptions};

/// The most expressions in the body of a stand-in: `0`, `None`, `Ok(())`, `Vec::new()`.
const CONSTANT_BODY: u32 = 3;

#[derive(Clone, Copy, Default)]
struct ImplStats {
    prod_impls: usize,
    cfg_gated_prod_impls: usize,
    test_impls: usize,
    has_blanket: bool,
    has_foreign: bool,
}

pub fn check(program: &Program, options: SingleImplTraitOptions) -> Vec<Diagnostic> {
    let mut stats: HashMap<ItemId, ImplStats> = HashMap::new();
    for imp in &program.trait_impls {
        let foreign = match options.self_scope {
            SelfScope::TraitCrate => !imp.self_in_trait_crate,
            SelfScope::Workspace => imp.self_key.is_none(),
        };
        let entry = stats.entry(imp.trait_item).or_default();
        if imp.is_blanket {
            entry.has_blanket = true;
        } else if foreign {
            entry.has_foreign = true;
        }
        if imp.test {
            entry.test_impls += 1;
        } else {
            entry.prod_impls += 1;
            if imp.cfg_gated {
                entry.cfg_gated_prod_impls += 1;
            }
        }
    }

    let uses = Uses::new(program);
    let mut diagnostics = Vec::new();
    for info in &program.traits {
        if !info.has_members || info.is_supertrait || info.used_as_dyn {
            continue;
        }
        let Some(item) = program.item(info.item) else {
            continue;
        };
        if item.is_test() || item.flags.contains(ItemFlags::FROM_MACRO) {
            continue;
        }
        if info
            .file
            .and_then(|f| program.file(f))
            .is_some_and(|file| file.generated || file.test)
        {
            continue;
        }
        let is_pub_lib = program
            .tree
            .package_of(item.owner)
            .is_some_and(|pkg| program.is_external_api_package(pkg));
        if info.exported && is_pub_lib {
            continue;
        }

        let trait_stats = stats.get(&info.item).copied().unwrap_or_default();
        if trait_stats.has_blanket || trait_stats.has_foreign {
            continue;
        }
        let doubles = if options.count_test_impls {
            trait_stats.test_impls
        } else {
            0
        };
        let Some(name) = item_display(program, info.item) else {
            continue;
        };
        let (message, evidence, fix, legit_if) =
            if trait_stats.prod_impls == 1 && trait_stats.cfg_gated_prod_impls == 1 {
                continue;
            } else if matches!((trait_stats.prod_impls, doubles), (0, _) | (1, 0)) {
                let (message, evidence, fix, legit_if) = advice(&name, trait_stats);
                (message, vec![evidence], fix, legit_if)
            } else if doubles > 0 {
                continue;
            } else if let Some(found) =
                uses.single_self(program, info.item, &name, options.count_test_impls)
            {
                found
            } else {
                continue;
            };
        let location = info
            .file
            .and_then(|f| program.file(f))
            .map(|file| Location::at(file.path.clone(), info.line, info.column));
        diagnostics.push(Diagnostic {
            edits: Vec::new(),
            declarations: Vec::new(),
            lint: Lint::SingleImplTrait,
            key: name,
            message,
            location,
            evidence,
            fix,
            legit_if,
        });
    }
    diagnostics
}

fn advice(name: &str, trait_stats: ImplStats) -> (String, String, String, String) {
    let test_impls = if trait_stats.test_impls == 0 {
        "no test implements it".to_owned()
    } else {
        format!(
            "only tests implement it ({})",
            counted(trait_stats.test_impls, "implementation")
        )
    };
    let (message, evidence, fix, legit_if) = if trait_stats.prod_impls == 0 {
        (
            format!("trait `{name}` has no production implementations"),
            format!("no production type implements `{name}`; {test_impls}"),
            if trait_stats.test_impls == 0 {
                format!("delete `{name}`, or implement it in production code")
            } else {
                format!(
                    "delete `{name}` with its test implementations, or implement it in production code"
                )
            },
            legit(
                Lint::SingleImplTrait,
                "implementations live outside this workspace, such as in a plugin crate that korsai does not check",
            ),
        )
    } else if trait_stats.test_impls == 0 {
        (
            format!("trait `{name}` has only 1 implementation and no test doubles"),
            format!("one production type implements `{name}`, and {test_impls}"),
            format!(
                "use the implementing type directly, move the methods of `{name}` into its inherent `impl`, and delete the trait"
            ),
            legit(
                Lint::SingleImplTrait,
                "a second implementation is planned soon, or the trait marks a boundary that other crates or a test double will fill",
            ),
        )
    } else {
        (
            format!(
                "trait `{name}` has only 1 production implementation; its test doubles do not count (`count_test_impls = false`)"
            ),
            format!("one production type implements `{name}`, and {test_impls}"),
            format!(
                "use the implementing type directly and test it as it is, move the methods of `{name}` into its inherent `impl`, and delete the trait"
            ),
            legit(
                Lint::SingleImplTrait,
                "production code needs the polymorphism, or the test doubles are the point of the trait; then keep it, or set `count_test_impls = true`",
            ),
        )
    };
    (message, evidence, fix, legit_if)
}

/// What production code does with the implementations of traits: the bound sites that name a
/// trait, the parameters that pass their types on, and the types that calls reach.
struct Uses<'p> {
    sites: HashMap<ItemId, Vec<&'p BoundSite>>,
    passes: HashMap<GenericParam, Vec<GenericParam>>,
    /// Workspace types whose implementation of a trait a call reaches directly.
    called: HashMap<ItemId, HashSet<ItemId>>,
    /// Traits with an associated constant or type, which code uses without a call.
    not_only_methods: HashSet<ItemId>,
    /// Workspace structs, enums and unions without fields or variants.
    fieldless: HashSet<ItemId>,
    /// `(trait, self type)` of the implementations with a method that does more than give a
    /// constant.
    working: HashSet<(ItemId, ItemId)>,
    /// The parameters each workspace type is the argument of, impl parameters left out.
    arguments_of: HashMap<ItemId, HashSet<GenericParam>>,
    /// Production trait impl self-types indexed by `trait_item`, in `program.trait_impls` order.
    prod_impls: HashMap<ItemId, Vec<Option<ItemId>>>,
}

/// The type text and optional workspace item id of a bound-site instantiation.
struct FilledArg {
    text: String,
    key: Option<ItemId>,
}

/// The types that the bound sites of one trait take, when every site is known.
#[derive(Default)]
struct Filled {
    sites: usize,
    first: Option<(String, u32, u32)>,
    selves: BTreeMap<u64, FilledArg>,
    /// Fieldless types that fill only this trait's bound sites and `Self`: no use of their own.
    fillers: BTreeMap<u64, FilledArg>,
    /// The types that code coerces to `dyn Trait` itself, not through a type parameter.
    objects: HashSet<u64>,
    reached: HashSet<ItemId>,
}

impl<'p> Uses<'p> {
    fn new(program: &'p Program) -> Self {
        let mut sites: HashMap<ItemId, Vec<&BoundSite>> = HashMap::new();
        for site in &program.bound_sites {
            sites.entry(site.trait_item).or_default().push(site);
        }
        let mut passes: HashMap<GenericParam, Vec<GenericParam>> = HashMap::new();
        let mut called: HashMap<ItemId, HashSet<ItemId>> = HashMap::new();
        let mut arguments_of: HashMap<ItemId, HashSet<GenericParam>> = HashMap::new();
        for instantiation in &program.instantiations {
            if let TyArg::Type { key: Some(key), .. } = instantiation.arg
                && program
                    .item(instantiation.param.owner)
                    .is_some_and(|owner| owner.kind != ItemKind::Impl)
            {
                arguments_of
                    .entry(key)
                    .or_default()
                    .insert(instantiation.param);
            }
            match &instantiation.arg {
                TyArg::Param(source) => {
                    passes.entry(*source).or_default().push(instantiation.param);
                }
                TyArg::Type { key: Some(key), .. }
                    if instantiation.param.index == 0
                        && program.trait_ids.contains(&instantiation.param.owner)
                        && instantiation
                            .holder
                            .and_then(|holder| program.item(holder))
                            .is_none_or(|holder| holder.kind != ItemKind::Impl) =>
                {
                    called
                        .entry(instantiation.param.owner)
                        .or_default()
                        .insert(*key);
                }
                TyArg::Type { .. } | TyArg::Opaque => {}
            }
        }
        for targets in passes.values_mut() {
            targets.sort_unstable();
            targets.dedup();
        }
        // By the module and name of the `impl` item: `<Disk as Store>`.
        let mut impls: HashMap<(NodeId, &str), (ItemId, Option<ItemId>)> = HashMap::new();
        let mut prod_impls: HashMap<ItemId, Vec<Option<ItemId>>> = HashMap::new();
        for imp in &program.trait_impls {
            let self_type = imp.self_key;
            if let Some(item) = imp.impl_item.and_then(|id| program.item(id)) {
                impls.insert((item.owner, &item.name), (imp.trait_item, self_type));
            }
            if !imp.test {
                prod_impls
                    .entry(imp.trait_item)
                    .or_default()
                    .push(self_type);
            }
        }
        // The parent of `<Disk as Store>::load` is the type `Disk`, which may implement many traits.
        let implemented = |method: ItemId| {
            let method = program.item(method)?;
            let (block, _) = method.name.rsplit_once("::")?;
            let &(trait_item, self_type) = impls.get(&(method.owner, block))?;
            Some((trait_item, self_type?))
        };
        for &(_, callee) in &program.dispatches {
            if let Some((trait_item, self_type)) = implemented(callee) {
                called.entry(trait_item).or_default().insert(self_type);
            }
        }
        let working = program
            .body_sizes
            .iter()
            .filter(|body| body.size > CONSTANT_BODY)
            .filter_map(|body| implemented(body.item))
            .collect();
        let not_only_methods = program
            .items
            .iter()
            .filter(|item| item.kind != ItemKind::Function)
            .filter_map(|item| item.parent)
            .filter(|parent| program.trait_ids.contains(parent))
            .collect();
        let fieldless = program
            .iter_items()
            .filter(|&(id, item)| {
                item.kind == ItemKind::Type && !program.with_members.contains(&id)
            })
            .map(|(id, _)| id)
            .collect();
        Uses {
            sites,
            passes,
            called,
            not_only_methods,
            fieldless,
            working,
            arguments_of,
            prod_impls,
        }
    }

    /// Whether a type that fills `param` reaches a call through `trait_item`'s `Self`, here or
    /// in a generic it is passed on to.
    fn dispatches(
        &self,
        param: GenericParam,
        trait_item: ItemId,
        objects: &HashSet<GenericParam>,
    ) -> bool {
        let target = GenericParam {
            owner: trait_item,
            index: 0,
        };
        let mut seen = HashSet::from([param]);
        let mut work = vec![param];
        while let Some(at) = work.pop() {
            if at == target || objects.contains(&at) {
                return true;
            }
            for &next in self.passes.get(&at).into_iter().flatten() {
                if seen.insert(next) {
                    work.push(next);
                }
            }
        }
        false
    }

    /// The types the bound sites of `trait_item` take; `None` when a site is out of korsai's
    /// sight.
    fn filled(&self, program: &Program, trait_item: ItemId, with_tests: bool) -> Option<Filled> {
        let sites = self.sites.get(&trait_item).map_or(&[][..], Vec::as_slice);
        let objects: HashSet<GenericParam> = sites
            .iter()
            .filter_map(|site| match site.kind {
                BoundKind::Dyn(TyArg::Param(source)) => Some(source),
                _ => None,
            })
            .collect();
        let mut filled = Filled::default();
        for site in sites {
            let set = match &site.kind {
                BoundKind::Untracked | BoundKind::Dyn(TyArg::Opaque) => return None,
                BoundKind::Dyn(TyArg::Type {
                    text, hash, key, ..
                }) => {
                    filled.add_object(text, *hash, *key);
                    filled.add_site(program, site);
                    continue;
                }
                BoundKind::Dyn(TyArg::Param(param)) => {
                    let set = program.instance_sets.get(param);
                    if set.is_some_and(|set| set.open) {
                        return None;
                    }
                    set
                }
                &BoundKind::Param(param) => {
                    let owner = program.item(param.owner)?;
                    if owner.flags.contains(ItemFlags::TRAIT_IMPL)
                        || program.used_outside(param.owner)
                    {
                        return None;
                    }
                    let set = program.instance_sets.get(&param);
                    if set.is_some_and(|set| set.open) {
                        return None;
                    }
                    if !self.not_only_methods.contains(&trait_item)
                        && !self.dispatches(param, trait_item, &objects)
                    {
                        continue;
                    }
                    if with_tests {
                        filled.add_tests(program.test_instances.get(&param));
                    }
                    set
                }
            };
            filled.add_site(program, site);
            if let Some(set) = set {
                for arg in set.fillers.values() {
                    filled.reached.extend(arg.key);
                }
                filled.add(&set.counted);
            }
        }
        if with_tests {
            let calls = GenericParam {
                owner: trait_item,
                index: 0,
            };
            for test in program.test_instances.get(&calls).into_iter().flatten() {
                filled.reached.extend(test.1.key);
            }
            filled.add_test_objects(program, trait_item)?;
        }
        self.set_fillers_apart(&mut filled, trait_item, sites);
        Some(filled)
    }

    /// Moves the fieldless types that fill no parameter but the bound sites and `Self` of
    /// `trait_item` from the selves to the fillers. Stateless unit-struct impls dispatched via
    /// `dyn Trait` (when two or more distinct concrete types coerce to `dyn Trait`) are kept, and
    /// so are types whose methods do real work without any state, such as parsers.
    fn set_fillers_apart(&self, filled: &mut Filled, trait_item: ItemId, sites: &[&BoundSite]) {
        if filled.objects.len() >= 2 {
            return;
        }
        let bounded: HashSet<GenericParam> = sites
            .iter()
            .filter_map(|site| match site.kind {
                BoundKind::Param(param) => Some(param),
                _ => None,
            })
            .chain([GenericParam {
                owner: trait_item,
                index: 0,
            }])
            .collect();
        let (fillers, selves) =
            std::mem::take(&mut filled.selves)
                .into_iter()
                .partition(|(_, arg)| {
                    arg.key.is_some_and(|key| {
                        self.fieldless.contains(&key)
                            && !self.working.contains(&(trait_item, key))
                            && self
                                .arguments_of
                                .get(&key)
                                .is_none_or(|params| params.is_subset(&bounded))
                    })
                });
        filled.selves = selves;
        filled.fillers = fillers;
    }

    /// A trait with several implementations whose bound sites take one type only, or whose
    /// calls reach at most one of them.
    fn single_self(
        &self,
        program: &Program,
        trait_item: ItemId,
        name: &str,
        with_tests: bool,
    ) -> Option<(String, Vec<String>, String, String)> {
        let mut filled = self.filled(program, trait_item, with_tests)?;
        filled
            .reached
            .extend(self.called.get(&trait_item).into_iter().flatten());
        let mut live = Vec::new();
        let mut unreached = Vec::new();
        for &self_type in self.prod_impls.get(&trait_item).into_iter().flatten() {
            let display = self_type.and_then(|id| item_display(program, id));
            match (self_type, display) {
                (Some(id), Some(display))
                    if !self.not_only_methods.contains(&trait_item)
                        && !filled.reached.contains(&id) =>
                {
                    unreached.push(format!("`{display}`"));
                }
                (_, display) => {
                    live.push(display.map_or_else(|| "a type".to_owned(), |d| format!("`{d}`")));
                }
            }
        }
        let total = live.len() + unreached.len();
        let legit_if = legit(
            Lint::SingleImplTrait,
            "the other implementations fill these sites in code korsai does not see (tests, other features, crates outside the workspace, macro output), or the trait is a world view a kernel takes as `&W` and its other implementation is the crate's one empty host, a shape that a project rule can allow",
        );
        if live.len() <= 1 && !unreached.is_empty() {
            unreached.sort();
            unreached.dedup();
            let reached = live
                .first()
                .map_or_else(|| "none of them".to_owned(), |only| format!("only {only}"));
            return Some((
                format!(
                    "trait `{name}` has {total} implementations, but calls and bound sites reach {reached}"
                ),
                vec![format!(
                    "no production call and no bound site reaches the implementations for {}",
                    unreached.join(", ")
                )],
                format!(
                    "delete the implementations that nothing reaches; with one left, use that type directly, move the methods of `{name}` into its inherent `impl`, and delete the trait"
                ),
                legit_if,
            ));
        }
        if filled.selves.len() != 1 {
            return None;
        }
        let (_, only) = filled.selves.pop_first()?;
        let place = filled.first.map_or_default(|(path, line, column)| {
            format!(" (the first at {path}:{line}:{column})")
        });
        let code = if with_tests {
            "production and test code fill"
        } else {
            "production code fills"
        };
        let mut evidence = vec![format!(
            "{code} {} that name `{name}` with `{}` only{place}; the other implementations are called directly or not at all",
            counted(filled.sites, "bound site"),
            only.text
        )];
        if !filled.fillers.is_empty() {
            let mut texts: Vec<String> = filled
                .fillers
                .values()
                .map(|arg| format!("`{}`", arg.text))
                .collect();
            texts.sort();
            texts.dedup();
            evidence.push(format!(
                "these types beside it fill the sites too, but have no fields and fill no parameter other than the bound sites of `{name}`, so they do not count: {}",
                texts.join(", ")
            ));
        }
        Some((
            format!(
                "trait `{name}` has {total} implementations, but every bound site gets only `{}`",
                only.text
            ),
            evidence,
            format!(
                "take `{}` at those sites, move the methods of `{name}` into inherent `impl`s of the types that implement it, and delete the trait",
                only.text
            ),
            legit_if,
        ))
    }
}

impl Filled {
    fn add<'a>(&mut self, args: impl IntoIterator<Item = (&'a u64, &'a InstanceArg)>) {
        for (&hash, arg) in args {
            self.reached.extend(arg.key);
            if is_dyn_object(&arg.text) {
                continue;
            }
            self.selves.entry(hash).or_insert_with(|| FilledArg {
                text: arg.text.clone(),
                key: arg.key,
            });
        }
    }

    fn add_tests(&mut self, tests: Option<&BTreeMap<u64, TestInstance>>) {
        for (&hash, test) in tests.into_iter().flatten() {
            self.reached.extend(test.key);
            if is_dyn_object(&test.text) {
                continue;
            }
            self.selves.entry(hash).or_insert_with(|| FilledArg {
                text: test.text.clone(),
                key: test.key,
            });
        }
    }

    fn add_object(&mut self, text: &str, hash: u64, key: Option<ItemId>) {
        self.reached.extend(key);
        self.objects.insert(hash);
        self.selves.entry(hash).or_insert_with(|| FilledArg {
            text: text.to_owned(),
            key,
        });
    }

    /// The types that test code coerces to `dyn Trait` of `trait_item`; `None` when one is out
    /// of korsai's sight. They stand beside production sites only: a trait that production code
    /// binds nowhere has no site to take one type.
    fn add_test_objects(&mut self, program: &Program, trait_item: ItemId) -> Option<()> {
        let bound = self.sites > 0;
        for object in program.test_objects.get(&trait_item).into_iter().flatten() {
            match object {
                TyArg::Type {
                    text, hash, key, ..
                } if bound => self.add_object(text, *hash, *key),
                TyArg::Type { key, .. } => self.reached.extend(*key),
                TyArg::Param(param) => {
                    let tests = program.test_instances.get(param);
                    if bound {
                        self.add_tests(tests);
                    } else {
                        self.reached
                            .extend(tests.into_iter().flatten().filter_map(|test| test.1.key));
                    }
                }
                TyArg::Opaque => return None,
            }
        }
        Some(())
    }

    fn add_site(&mut self, program: &Program, site: &BoundSite) {
        self.sites += 1;
        if self.first.is_none() {
            self.first = program
                .file(site.file)
                .map(|file| (file.path.clone(), site.line, site.column));
        }
    }
}

fn is_dyn_object(text: &str) -> bool {
    text.starts_with("dyn ") || text.starts_with("(dyn ")
}
