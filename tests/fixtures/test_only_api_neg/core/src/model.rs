pub struct State {
    pub level: u32,
}

impl State {
    #[cfg(test)]
    pub(crate) fn doubled(&self) -> u32 {
        self.level * 2
    }
}

#[cfg(feature = "extra")]
pub fn boosted(state: &State) -> u32 {
    state.level * 2
}

/// The binary `daemon` requires the feature; no dependency but a dev-dependency asks for it.
#[cfg(feature = "daemon")]
pub fn serve(state: &State) -> u32 {
    state.level + 1
}

/// `daemon` implies `signals`.
#[cfg(feature = "signals")]
pub fn on_signal(state: &State) -> u32 {
    state.level + 2
}

#[cfg(test)]
fn sample() -> State {
    State { level: 7 }
}

#[cfg(test)]
mod tests {
    #[test]
    fn boosts() {
        assert_eq!(super::boosted(&super::sample()), 14);
    }

    #[test]
    fn doubles_a_scratch_state() {
        assert_eq!(crate::scratch::scratch_state().doubled(), 10);
    }
}
