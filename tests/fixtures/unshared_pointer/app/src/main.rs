//! Pointers with one owner (`Found*`) and those that need the count (`Fine*`).

mod objects;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};

use store::{ClonedElsewhere, Persistent, Slot, serve, twice};

#[derive(Default)]
struct FoundRegistry(Vec<String>);

#[derive(Default)]
struct FoundSettings(u32);

struct FoundInAGenericSlot(u32);

struct FoundInAThread(u32);

struct FoundNode {
    children: Vec<Rc<RefCell<FoundNode>>>,
}

trait FoundStorage {
    fn len(&self) -> usize;
}

struct Disk(usize);

impl FoundStorage for Disk {
    fn len(&self) -> usize {
        self.0
    }
}

struct Applicator {
    registry: Arc<Mutex<FoundRegistry>>,
    settings: Rc<FoundSettings>,
    storage: Arc<dyn FoundStorage>,
}

struct FoundByAClosure(u32);

struct FineCloned(u32);

struct FineClonedByName(u32);

struct FineClonedInAMap(u32);

struct FineInACloneHolder(u32);

#[derive(Clone)]
struct Holder {
    inner: Arc<FineInACloneHolder>,
}

struct FineWeak(u32);

struct FineCompared(u32);

struct FineUnwrapped(u32);

struct FineGeneric(u32);

struct FineState(u32);

struct FineSelf(u32);

impl FineSelf {
    fn run(self: Arc<Self>) -> u32 {
        self.0
    }
}

struct FineInATest(u32);

struct FineWaker;

impl std::task::Wake for FineWaker {
    fn wake(self: Arc<Self>) {}
}

trait FineObject {
    fn id(&self) -> u32;
}

struct Object(u32);

impl FineObject for Object {
    fn id(&self) -> u32 {
        self.0
    }
}

struct FineCapturedAndCloned(u32);

/// Clones that hide in the implementation of a trait.
mod hidden {
    use std::ops::Add;
    use std::rc::Rc;
    use std::sync::Arc;

    struct FoundBehindATrait(u32);

    struct FoundInAnyClosure(u32);

    struct FineByAnImplBound(u32);

    struct FineByAGenericCall(u32);

    struct FineByADynCall(u32);

    struct FineByALoop(u32);

    struct FineByAnOperator(u32);

    struct FineFromASlice(u32);

    struct FineConcatenated(u32);

    struct FineByAnImplForArc(u32);

    struct FineByADestructor(u32);

    struct FineDeepInside(u32);

    struct ClonesInDrop<T: Clone> {
        value: T,
    }

    impl<T: Clone> Drop for ClonesInDrop<T> {
        fn drop(&mut self) {
            drop(self.value.clone());
        }
    }

    type Nested<T> = Option<Option<Option<Option<Option<Option<T>>>>>>;

    fn both<T: Clone>(value: T) -> (T, T) {
        (value.clone(), value)
    }

    trait Source {
        type Out;
        fn get(&self) -> Self::Out;
    }

    struct Slot<T>(T);

    impl<T: Clone> Source for Slot<T> {
        type Out = T;
        fn get(&self) -> T {
            self.0.clone()
        }
    }

    impl<T: Clone> IntoIterator for &Slot<T> {
        type Item = T;
        type IntoIter = std::iter::Once<T>;
        fn into_iter(self) -> Self::IntoIter {
            std::iter::once(self.0.clone())
        }
    }

    impl<T: Clone> Add for Slot<T> {
        type Output = [T; 3];
        fn add(self, other: Self) -> [T; 3] {
            [self.0.clone(), self.0, other.0]
        }
    }

    fn generic<S: Source>(source: &S) -> S::Out {
        source.get()
    }

    trait Again {
        fn again(&self) -> Self;
    }

    impl<T> Again for Arc<T> {
        fn again(&self) -> Self {
            Self::clone(self)
        }
    }

    trait Read {
        fn read(&self, by: &u32) -> u32;
    }

    impl Read for Slot<Rc<FoundBehindATrait>> {
        fn read(&self, by: &u32) -> u32 {
            self.0.0 + by
        }
    }

    impl<F: for<'a> Fn(&'a u32) -> u32> Read for F {
        fn read(&self, by: &u32) -> u32 {
            self(by)
        }
    }

    pub fn total() -> u32 {
        let bound = Slot(Arc::new(FineByAnImplBound(1)));
        let called = Slot(Rc::new(FineByAGenericCall(1)));
        let object: Box<dyn Source<Out = Rc<FineByADynCall>>> =
            Box::new(Slot(Rc::new(FineByADynCall(1))));
        let mut total = bound.get().0 + generic(&called).0 + object.get().0;
        for item in &Slot(Rc::new(FineByALoop(1))) {
            total += item.0;
        }
        let sum = Slot(Rc::new(FineByAnOperator(1))) + Slot(Rc::new(FineByAnOperator(2)));
        total += sum.iter().map(|item| item.0).sum::<u32>();
        let items = [Rc::new(FineFromASlice(1))];
        let copies: Vec<Rc<FineFromASlice>> = Vec::from(&items[..]);
        total += copies[0].0 + items[0].0;
        let items = [Rc::new(FineConcatenated(1))];
        total += [&items[..], &items[..]].concat()[1].0;
        let twice = Arc::new(FineByAnImplForArc(1));
        total += twice.again().0 + twice.0;
        let holder = ClonesInDrop {
            value: Rc::new(FineByADestructor(1)),
        };
        total += holder.value.0;
        let deep: Nested<Nested<Rc<FineDeepInside>>> = Some(Some(Some(Some(Some(Some(Some(
            Some(Some(Some(Some(Some(Rc::new(FineDeepInside(1))))))),
        )))))));
        total += u32::from(both(deep).0.is_some());
        total += Slot(Rc::new(FoundBehindATrait(1))).read(&1);
        let captured = Rc::new(FoundInAnyClosure(1));
        total + (move |by: &u32| captured.0 + by).read(&1)
    }
}

fn count(node: &FoundNode) -> usize {
    1 + node
        .children
        .iter()
        .map(|child| count(&child.borrow()))
        .sum::<usize>()
}

fn call_both(run: impl Fn() -> u32 + Clone) -> u32 {
    let again = run.clone();
    run() + again()
}

fn main() {
    let applicator = Applicator {
        registry: Arc::new(Mutex::new(FoundRegistry::default())),
        settings: Rc::new(FoundSettings::default()),
        storage: Arc::new(Disk(1)),
    };
    let hidden = hidden::total();
    let mut total = applicator.registry.lock().map_or(0, |names| names.0.len());
    total += objects::total();
    total += applicator.settings.0 as usize + applicator.storage.len();
    let slot = Slot::new(Arc::new(FoundInAGenericSlot(1)));
    total += slot.value.0 as usize;
    let moved = Arc::new(FoundInAThread(1));
    let thread = std::thread::spawn(move || moved.0);
    total += thread.join().map_or(0, |n| n as usize);
    let leaf = Rc::new(RefCell::new(FoundNode {
        children: Vec::new(),
    }));
    total += count(&FoundNode {
        children: vec![leaf],
    });

    let by_closure = Arc::new(FoundByAClosure(1));
    let callback: Rc<dyn Fn() -> u32> = Rc::new(move || by_closure.0);
    total += callback() as usize;

    let cloned = Arc::new(FineCloned(1));
    let other = cloned.clone();
    let named = Rc::new(FineClonedByName(1));
    let names = [&named].map(Rc::clone);
    let map = HashMap::from([(1, Arc::new(FineClonedInAMap(1)))]);
    let copy = map.clone();
    let holder = Holder {
        inner: Arc::new(FineInACloneHolder(1)),
    };
    let weak_source = Arc::new(FineWeak(1));
    let weak: Weak<FineWeak> = Arc::downgrade(&weak_source);
    let compared = Rc::new(FineCompared(1));
    let same = Rc::ptr_eq(&compared, &compared);
    let unwrapped = Arc::try_unwrap(Arc::new(FineUnwrapped(1))).map_or(0, |value| value.0);
    let persistent = Persistent::new(Arc::new(FineGeneric(1)));
    let (first, second) = serve(Arc::new(FineState(1)));
    let run = Arc::new(FineSelf(1)).run();
    let elsewhere = Arc::new(ClonedElsewhere(1));
    let tested = Arc::new(FineInATest(1));
    let waker = std::task::Waker::from(Arc::new(FineWaker));
    let object: Arc<dyn FineObject> = Arc::new(Object(1));
    let objects = vec![object; 2];
    let captured = Rc::new(FineCapturedAndCloned(1));
    let sum = call_both(move || captured.0);
    waker.wake_by_ref();
    println!(
        "{hidden} {total} {} {} {} {} {} {same} {unwrapped} {} {} {run} {} {} {} {sum}",
        cloned.0 + other.0,
        names[0].0,
        copy[&1].0,
        holder.inner.0,
        weak.upgrade().map_or(0, |value| value.0) + weak_source.0,
        persistent.again().0,
        first.0 + second.0,
        twice(&elsewhere).1,
        tested.0 + compared.0,
        objects.iter().map(|object| object.id()).sum::<u32>(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_shares_it() {
        let tested = Arc::new(FineInATest(1));
        assert_eq!(tested.clone().0, tested.0);
    }
}
