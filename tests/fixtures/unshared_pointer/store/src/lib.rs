//! What another crate of the workspace does with pointers it gets.

use std::sync::Arc;

/// Clones what it holds, under the name `Arc<G>`.
pub struct Persistent<G> {
    generator: Arc<G>,
}

impl<G> Persistent<G> {
    pub fn new(generator: Arc<G>) -> Self {
        Self { generator }
    }

    pub fn again(&self) -> Arc<G> {
        Arc::clone(&self.generator)
    }
}

/// Holds its value and never clones it.
pub struct Slot<T> {
    pub value: T,
}

impl<T> Slot<T> {
    pub fn new(value: T) -> Self {
        Self { value }
    }
}

pub trait State: Clone {}

impl<T> State for Arc<T> {}

pub fn serve<S: State>(state: S) -> (S, S) {
    (state.clone(), state)
}

pub struct ClonedElsewhere(pub u32);

pub fn twice(value: &Arc<ClonedElsewhere>) -> (Arc<ClonedElsewhere>, u32) {
    (value.clone(), value.0)
}
