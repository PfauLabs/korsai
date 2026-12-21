pub fn dead_exported() -> u32 {
    1
}

pub fn only_internal() -> u32 {
    2
}

pub fn entry() -> u32 {
    only_internal()
}

pub trait OnlyOne {
    fn run(&self) -> u32;
}

pub struct ImplOne;

impl OnlyOne for ImplOne {
    fn run(&self) -> u32 {
        3
    }
}

pub struct SingleGen<T>(pub T);

pub trait BoundTrait {
    fn value(&self) -> u32;
}

pub struct ConcreteA(pub u32);
impl BoundTrait for ConcreteA {
    fn value(&self) -> u32 {
        self.0
    }
}

pub struct ConcreteB(pub u32);
impl BoundTrait for ConcreteB {
    fn value(&self) -> u32 {
        self.0
    }
}

pub fn overwide<T: BoundTrait>(item: &T) -> u32 {
    item.value()
}
