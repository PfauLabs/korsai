//! Pointers that become trait objects.

use std::sync::Arc;

struct FineAsABus<E>(Vec<E>);

struct FineAsAGenericBus<E>(Vec<E>);

struct FineAsALibraryTrait<E>(Vec<E>);

struct FoundAsAGenericSink<E>(Vec<E>);

/// Generic, and shared as an `Arc<dyn Bus<..>>`.
trait Bus<E> {
    fn sent(&self) -> usize;
}

impl<E> Bus<E> for FineAsABus<E> {
    fn sent(&self) -> usize {
        self.0.len()
    }
}

impl<E> FineAsABus<E> {
    fn shared(self) -> Arc<dyn Bus<E>>
    where
        E: 'static,
    {
        Arc::new(self)
    }
}

/// Generic, and shared by generic code alone.
trait Relay<E> {
    fn sent(&self) -> usize;
}

impl<E> Relay<E> for FineAsAGenericBus<E> {
    fn sent(&self) -> usize {
        self.0.len()
    }
}

fn relayed<E: 'static>(events: Vec<E>) -> usize {
    let relay: Arc<dyn Relay<E>> = Arc::new(FineAsAGenericBus(events));
    let again = Arc::clone(&relay);
    relay.sent() + again.sent()
}

impl<E> AsRef<[E]> for FineAsALibraryTrait<E> {
    fn as_ref(&self) -> &[E] {
        &self.0
    }
}

fn listed<E: 'static>(events: Vec<E>) -> usize {
    let list: Arc<dyn AsRef<[E]>> = Arc::new(FineAsALibraryTrait(events));
    let again = Arc::clone(&list);
    (*list).as_ref().len() + (*again).as_ref().len()
}

/// Generic, and never shared.
trait Sink<E> {
    fn taken(&self) -> usize;
}

impl<E> Sink<E> for FoundAsAGenericSink<E> {
    fn taken(&self) -> usize {
        self.0.len()
    }
}

fn sunk<E: 'static>(events: Vec<E>) -> usize {
    let sink: Arc<dyn Sink<E>> = Arc::new(FoundAsAGenericSink(events));
    sink.taken()
}

struct FineShared(u32);

struct FineBesideAShared(u32);

struct FoundBesideAnUnshared(u32);

/// Its object has a second owner when it comes from a `FineShared`.
trait Clock {
    fn now(&self) -> u32;
}

impl Clock for FineShared {
    fn now(&self) -> u32 {
        self.0
    }
}

impl Clock for FineBesideAShared {
    fn now(&self) -> u32 {
        self.0
    }
}

/// No pointer that becomes its object has a second owner.
trait Label {
    fn text(&self) -> String;
}

impl Label for FineBesideAShared {
    fn text(&self) -> String {
        self.0.to_string()
    }
}

impl Label for FoundBesideAnUnshared {
    fn text(&self) -> String {
        self.0.to_string()
    }
}

fn read(clock: Arc<dyn Clock>) -> u32 {
    clock.now()
}

fn show(label: Arc<dyn Label>) -> usize {
    label.text().len()
}

pub fn total() -> usize {
    let bus = FineAsABus(vec![1_u8]).shared();
    let again = Arc::clone(&bus);
    let events = bus.sent() + again.sent() + relayed(vec![1_u8]) + listed(vec![1_u8]);
    let shared = Arc::new(FineShared(1));
    let ticks = read(shared.clone()) + shared.now() + read(Arc::new(FineBesideAShared(1)));
    let labels = show(Arc::new(FineBesideAShared(2))) + show(Arc::new(FoundBesideAnUnshared(1)));
    events + sunk(vec![1_u8]) + labels + ticks as usize
}
