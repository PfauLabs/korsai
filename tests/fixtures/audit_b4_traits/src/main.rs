// 1. Stateless unit structs dispatched through `&[&dyn Flag]`, plus a `dyn -> dyn` coercion
// and a `?Sized` generic called with `dyn Flag`: must NOT trigger `single-impl-trait`.
trait Flag: Send + Sync {
    fn name(&self) -> &'static str;
}

struct FlagA;
struct FlagB;
struct FlagC;

impl Flag for FlagA {
    fn name(&self) -> &'static str {
        "a"
    }
}

impl Flag for FlagB {
    fn name(&self) -> &'static str {
        "b"
    }
}

impl Flag for FlagC {
    fn name(&self) -> &'static str {
        "c"
    }
}

const FLAGS: &[&dyn Flag] = &[&FlagA, &FlagB, &FlagC];

fn inspect<F: ?Sized + Flag>(flag: &F) -> &'static str {
    flag.name()
}

fn coerce_dyn(flag: &(dyn Flag + Send + Sync)) -> &dyn Flag {
    flag
}

// 2. Mix of 1 stateful impl and stateless unit-struct impls dispatched through `dyn Provider`:
// must NOT trigger `single-impl-trait`.
trait Provider {
    fn id(&self) -> u32;
}

struct DynamicProvider {
    id: u32,
}

struct StaticA;
struct StaticB;

impl Provider for DynamicProvider {
    fn id(&self) -> u32 {
        self.id
    }
}

impl Provider for StaticA {
    fn id(&self) -> u32 {
        1
    }
}

impl Provider for StaticB {
    fn id(&self) -> u32 {
        2
    }
}

fn sum_providers(providers: &[&dyn Provider]) -> u32 {
    providers.iter().map(|p| p.id()).sum()
}

// 3. Positive case: two impls, only one ever reaches a `dyn` bound site -> MUST report.
trait BadSingleDyn {
    fn go(&self) -> u32;
}

struct UsedDyn {
    x: u32,
}

struct UnusedDyn {
    y: u32,
}

impl BadSingleDyn for UsedDyn {
    fn go(&self) -> u32 {
        self.x
    }
}

impl BadSingleDyn for UnusedDyn {
    fn go(&self) -> u32 {
        self.y
    }
}

fn run_bad(item: &dyn BadSingleDyn) -> u32 {
    item.go()
}

// 4. Platform-gated single impl on the impl item itself: must NOT trigger `single-impl-trait`.
trait PlatformIo {
    fn fd(&self) -> u32;
}

struct NativeIo {
    fd: u32,
}

#[cfg(any(unix, windows))]
impl PlatformIo for NativeIo {
    fn fd(&self) -> u32 {
        self.fd
    }
}

// 5. Platform-gated single impl inside an ancestor gated module: must NOT trigger `single-impl-trait`.
trait ModuleGated {
    fn tag(&self) -> u32;
}

#[cfg(any(unix, windows))]
mod platform_mod {
    use super::ModuleGated;

    pub struct ModImpl {
        pub tag: u32,
    }

    impl ModuleGated for ModImpl {
        fn tag(&self) -> u32 {
            self.tag
        }
    }
}

// 6. Positive case: unconditional sole impl -> MUST report.
trait PlainSingle {
    fn val(&self) -> u32;
}

struct OnlyOne {
    val: u32,
}

impl PlainSingle for OnlyOne {
    fn val(&self) -> u32 {
        self.val
    }
}

fn main() {
    let first = coerce_dyn(FLAGS[0]);
    let dyn_provider = DynamicProvider { id: 10 };
    let providers: &[&dyn Provider] = &[&dyn_provider, &StaticA, &StaticB];
    let used = UsedDyn { x: 5 };
    let unused = UnusedDyn { y: 6 };
    let io = NativeIo { fd: 3 };
    let mod_impl = platform_mod::ModImpl { tag: 7 };
    let only = OnlyOne { val: 9 };
    println!(
        "{} {} {} {} {} {} {} {}",
        inspect(first),
        sum_providers(providers),
        run_bad(&used),
        unused.go(),
        io.fd(),
        mod_impl.tag(),
        only.val(),
        FLAGS.len(),
    );
}
