use rustc_attr_ir::LangItem;
use rustc_hir::Mutability;
use rustc_hir::def_id::DefId;
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{self, GenericArgKind, Ty, TyCtxt};
use rustc_span::{Symbol, sym};

use korsai::wire::WireShape;

const PLAIN: [&str; 14] = [
    "String",
    "Path",
    "PathBuf",
    "OsStr",
    "OsString",
    "CStr",
    "CString",
    "Ipv4Addr",
    "Ipv6Addr",
    "IpAddr",
    "SocketAddr",
    "Duration",
    "SystemTime",
    "Instant",
];

const HOLDERS: [&str; 6] = ["Cell", "RefCell", "Rc", "Arc", "Mutex", "RwLock"];

const HANDED_OUT: [(&str, &str); 15] = [
    ("String", "str"),
    ("PathBuf", "Path"),
    ("OsString", "OsStr"),
    ("CString", "CStr"),
    ("AtomicBool", "bool"),
    ("AtomicI8", "i8"),
    ("AtomicI16", "i16"),
    ("AtomicI32", "i32"),
    ("AtomicI64", "i64"),
    ("AtomicIsize", "isize"),
    ("AtomicU8", "u8"),
    ("AtomicU16", "u16"),
    ("AtomicU32", "u32"),
    ("AtomicU64", "u64"),
    ("AtomicUsize", "usize"),
];

const LENDERS: [(&str, Mutability); 2] = [("Ref", Mutability::Not), ("RefMut", Mutability::Mut)];

const LENDER_ENDINGS: [(&str, Mutability); 3] = [
    ("ReadGuard", Mutability::Not),
    ("Guard", Mutability::Mut),
    ("Mut", Mutability::Mut),
];

enum TypeName {
    Sym(Symbol),
    Static(&'static str),
}

impl TypeName {
    fn as_str(&self) -> &str {
        match self {
            Self::Sym(sym) => sym.as_str(),
            Self::Static(s) => s,
        }
    }
}

fn is_scalar(ty: Ty<'_>) -> bool {
    matches!(
        ty.kind(),
        ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_) | ty::Float(_)
    )
}

fn name<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<TypeName> {
    match ty.kind() {
        ty::Adt(def, _) => Some(TypeName::Sym(tcx.item_name(def.did()))),
        ty::Str => Some(TypeName::Static("str")),
        ty::Bool => Some(TypeName::Static("bool")),
        ty::Char => Some(TypeName::Static("char")),
        ty::Int(int) => Some(TypeName::Static(int.name_str())),
        ty::Uint(uint) => Some(TypeName::Static(uint.name_str())),
        ty::Float(float) => Some(TypeName::Static(float.name_str())),
        _ => None,
    }
}

fn type_args<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Vec<Ty<'tcx>> {
    match ty.kind() {
        ty::Adt(_, args) => args
            .iter()
            .filter_map(|arg| match arg.kind() {
                GenericArgKind::Type(ty)
                    if name(tcx, ty).as_ref().map(TypeName::as_str) != Some("Global") =>
                {
                    Some(ty)
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn holds_nothing<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    ty.is_unit()
        || matches!(
            ty.kind(),
            ty::Adt(adt, _)
                if adt.is_phantom_data() || tcx.item_name(adt.did()).as_str() == "PhantomPinned"
        )
}

fn is_scalar_value<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    if ty.is_ref() {
        return false;
    }
    if is_scalar(ty) {
        return true;
    }
    if let ty::Adt(adt_def, _) = ty.kind() {
        if adt_def.is_enum() && adt_def.variants().iter().all(|v| v.fields.is_empty()) {
            return true;
        }
        if tcx.is_diagnostic_item(sym::Option, adt_def.did()) {
            let args = type_args(tcx, ty);
            return matches!(args.as_slice(), [only] if is_scalar_value(tcx, *only));
        }
    }
    false
}

pub fn shape<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> WireShape {
    if holds_nothing(tcx, ty) {
        WireShape::Nothing
    } else if is_scalar_value(tcx, ty) {
        WireShape::Scalar
    } else if is_plain(tcx, ty) {
        WireShape::Plain
    } else {
        WireShape::Other
    }
}

fn is_plain<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    let ty = ty.peel_refs();
    if is_scalar_value(tcx, ty) || matches!(ty.kind(), ty::Str) {
        return true;
    }
    match ty.kind() {
        ty::Tuple(fields) => fields.iter().all(|part| is_plain(tcx, part)),
        ty::Slice(element) | ty::Array(element, _) => is_plain(tcx, element),
        ty::Adt(adt, _) => {
            let args = type_args(tcx, ty);
            if adt.is_box()
                || tcx.is_diagnostic_item(sym::Option, adt.did())
                || tcx.is_diagnostic_item(sym::Vec, adt.did())
            {
                return matches!(args.as_slice(), [only] if is_plain(tcx, *only));
            }
            args.is_empty() && PLAIN.contains(&tcx.item_name(adt.did()).as_str())
        }
        _ => false,
    }
}

pub fn lends<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Mutability> {
    if matches!(ty.kind(), ty::Alias(_, alias) if matches!(alias.kind, ty::Opaque { .. })) {
        return Some(Mutability::Mut);
    }
    let ty_name = name(tcx, ty)?;
    let ty_name = ty_name.as_str();
    LENDERS
        .iter()
        .find(|(lender, _)| *lender == ty_name)
        .or_else(|| {
            LENDER_ENDINGS
                .iter()
                .find(|(ending, _)| ty_name.ends_with(ending))
        })
        .map(|&(_, mutability)| mutability)
}

/// How large a type in a field of `ty`, or in a field of that, may be. A type such as
/// `struct Tree<T>(T, Option<Box<Tree<(T, T)>>>)` holds ever larger ones and has no end.
pub fn growth_limit(ty: Ty<'_>) -> usize {
    ty.walk().count() + 100
}

pub fn outgrows(ty: Ty<'_>, limit: usize) -> bool {
    ty.walk().nth(limit).is_some()
}

pub fn parts(ty: Ty<'_>) -> Vec<Ty<'_>> {
    let mut collected = Vec::new();
    for arg in ty.walk() {
        if let GenericArgKind::Type(part) = arg.kind() {
            collected.push(part);
        }
    }
    collected
}

/// The types a value of `ty` holds. A function pointer holds no type of its signature.
pub fn held_parts(ty: Ty<'_>) -> Vec<Ty<'_>> {
    let mut collected = Vec::new();
    let mut walk = ty.walk();
    while let Some(arg) = walk.next() {
        if let GenericArgKind::Type(part) = arg.kind() {
            collected.push(part);
            if matches!(part.kind(), ty::FnPtr(..)) {
                walk.skip_current_subtree();
            }
        }
    }
    collected
}

/// A type as an error message names it: a struct or enum by its full path without generic
/// arguments (`std::io::Error`), anything else as rustc prints it.
pub fn path_text<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> String {
    with_no_trimmed_paths!(match ty.kind() {
        ty::Adt(adt, _) if !adt.is_box() => tcx.def_path_str(adt.did()),
        _ => ty.to_string(),
    })
}

/// Whether `ty` is `str` or `String` behind any references.
pub fn is_text<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    match ty.peel_refs().kind() {
        ty::Str => true,
        ty::Adt(adt, _) => tcx.is_lang_item(adt.did(), LangItem::String),
        _ => false,
    }
}

/// Whether `ty` is `serde_json::Value` behind any references.
pub fn is_json(tcx: TyCtxt<'_>, ty: Ty<'_>) -> bool {
    matches!(ty.peel_refs().kind(), ty::Adt(adt, _) if is_json_value(tcx, adt.did()))
}

/// Whether `def_id` is `serde_json::Value`.
pub fn is_json_value(tcx: TyCtxt<'_>, def_id: DefId) -> bool {
    tcx.crate_name(def_id.krate).as_str() == "serde_json"
        && tcx.item_name(def_id).as_str() == "Value"
}

pub fn text<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> String {
    let ty = ty.peel_refs();
    match ty.kind() {
        ty::Adt(adt, _) => {
            let ty_name = tcx.item_name(adt.did());
            let args = type_args(tcx, ty);
            if args.is_empty() {
                ty_name.as_str().to_owned()
            } else {
                let rendered: Vec<String> = args.into_iter().map(|a| text(tcx, a)).collect();
                format!("{ty_name}<{}>", rendered.join(", "))
            }
        }
        ty::Slice(inner) => format!("[{}]", text(tcx, inner)),
        ty::Array(inner, len) => format!("[{}; {len}]", text(tcx, inner)),
        ty::Tuple(fields) => {
            let rendered: Vec<String> = fields.iter().map(|f| text(tcx, f)).collect();
            format!("({})", rendered.join(", "))
        }
        ty::Param(param) => param.name.as_str().to_owned(),
        ty::RawPtr(inner, mutbl) => {
            let prefix = if mutbl.is_mut() { "*mut " } else { "*const " };
            format!("{prefix}{}", text(tcx, inner))
        }
        _ => ty.to_string(),
    }
}

pub fn mentioned<'tcx>(tcx: TyCtxt<'tcx>, written: &[Ty<'tcx>], field: Ty<'tcx>) -> bool {
    if written.is_empty() {
        return true;
    }
    let field = field.peel_refs();
    let peeled = peel_holders(tcx, field);
    let shapes = [text(tcx, field), text(tcx, peeled)];
    let peeled_name = name(tcx, peeled);
    let handed_out = peeled_name.as_ref().and_then(|n| {
        let s = n.as_str();
        HANDED_OUT
            .iter()
            .find_map(|&(from, to)| (from == s).then_some(to))
    });
    let element =
        matches!(peeled.kind(), ty::Adt(adt, _) if tcx.is_diagnostic_item(sym::Vec, adt.did()))
            .then(|| type_args(tcx, peeled).into_iter().next())
            .flatten()
            .map(|el| text(tcx, el));
    written.iter().any(|&ty| {
        let rendered = text(tcx, ty);
        let stripped = ty.peel_refs();
        shapes.contains(&rendered)
            || handed_out
                .is_some_and(|to| name(tcx, stripped).as_ref().map(TypeName::as_str) == Some(to))
            || element.as_ref().is_some_and(
                |el| matches!(stripped.kind(), ty::Slice(inner) if &text(tcx, inner) == el),
            )
    })
}

fn peel_holders<'tcx>(tcx: TyCtxt<'tcx>, mut ty: Ty<'tcx>) -> Ty<'tcx> {
    loop {
        let ty::Adt(adt, _) = ty.kind() else {
            return ty;
        };
        let is_holder = adt.is_box()
            || tcx.is_diagnostic_item(sym::Option, adt.did())
            || HOLDERS.contains(&tcx.item_name(adt.did()).as_str());
        if !is_holder {
            return ty;
        }
        let args = type_args(tcx, ty);
        match args.as_slice() {
            [inner] => ty = *inner,
            _ => return ty,
        }
    }
}
