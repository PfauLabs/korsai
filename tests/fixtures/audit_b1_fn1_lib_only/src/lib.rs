pub fn exported_fn() -> u32 {
    internal_helper()
}

pub fn internal_helper() -> u32 {
    1
}

pub trait ExportedTrait {
    fn run(&self) -> u32;
}

pub struct OnlyImpl;
impl ExportedTrait for OnlyImpl {
    fn run(&self) -> u32 {
        2
    }
}

pub struct ExportedGen<T>(pub T);

pub fn make_gen() -> ExportedGen<u32> {
    ExportedGen(3)
}
