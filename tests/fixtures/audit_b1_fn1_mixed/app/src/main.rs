use internal::OnlyOne as _;
use published::OnlyOne as _;

fn main() {
    let a = internal::entry();
    let b = internal::ImplOne.run();
    let c = internal::SingleGen(1u32).0;
    let d = internal::overwide(&internal::ConcreteA(4));
    let _ = internal::ConcreteB(5).0;

    let pa = published::entry();
    let pb = published::ImplOne.run();
    let pc = published::SingleGen(1u32).0;
    let pd = published::overwide(&published::ConcreteA(4));
    let _ = published::ConcreteB(5).0;

    println!("{}", a + b + c + d + pa + pb + pc + pd);
}
