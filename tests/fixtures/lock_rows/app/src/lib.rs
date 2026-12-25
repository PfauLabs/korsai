use std::ops::Add;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

pub enum Refusal {
    Full,
    Closed,
}

struct Credit {
    credits: u32,
    closed: bool,
}

pub struct Credits {
    state: Mutex<Credit>,
}

impl Credits {
    pub fn grant(&self, extra: u32) {
        let mut st = self.state.lock().expect("credits");
        if st.closed {
            return;
        }
        st.credits = st.credits.saturating_add(extra);
    }

    pub fn acquire(&self) -> Result<(), Refusal> {
        let mut st = self.state.lock().expect("credits");
        if st.closed {
            return Err(Refusal::Closed);
        }
        if st.credits == 0 {
            return Err(Refusal::Full);
        }
        st.credits -= 1;
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().expect("credits").closed
    }
}

struct Anchor {
    leader: Option<u32>,
    peers: Vec<u32>,
}

pub struct Anchors {
    state: Mutex<Anchor>,
}

impl Anchors {
    pub fn leader(&self) -> Option<u32> {
        self.state.lock().expect("anchors").leader
    }

    pub fn peer_count(&self) -> usize {
        self.state.lock().expect("anchors").peers.len()
    }

    pub fn elect(&self, id: u32) {
        let mut st = self.state.lock().expect("anchors");
        st.leader = Some(id);
    }
}

struct Wide {
    sent: u64,
    acked: u32,
}

pub struct Wires {
    state: Mutex<Wide>,
}

impl Wires {
    pub fn sent(&self) -> u64 {
        self.state.lock().expect("wires").sent
    }

    pub fn ack(&self, count: u32) {
        let mut st = self.state.lock().expect("wires");
        st.acked = count;
    }
}

pub struct Ledger {
    state: Mutex<Credit>,
}

impl Ledger {
    pub fn put(&self, credits: u32) {
        let mut st = self.state.lock().expect("ledger");
        assert!(credits < 100, "too many");
        st.credits = credits;
    }

    pub fn peek(&self) -> u32 {
        self.state.lock().expect("ledger").credits
    }
}

fn limited(credits: u32) -> u32 {
    assert!(credits < 100, "too many");
    credits
}

pub struct Via {
    state: Mutex<Credit>,
}

impl Via {
    pub fn set(&self, credits: u32) {
        let mut st = self.state.lock().expect("via");
        st.credits = limited(credits);
    }
}

fn plain(credits: u32) -> u32 {
    credits.saturating_add(1)
}

pub struct Helped {
    state: Mutex<Credit>,
}

impl Helped {
    pub fn bump(&self) {
        let mut st = self.state.lock().expect("helped");
        st.credits = plain(st.credits);
    }
}

pub struct Early {
    state: Mutex<Credit>,
}

impl Early {
    pub fn early(&self, at: usize) -> u32 {
        let st = self.state.lock().expect("early");
        let credits = st.credits;
        drop(st);
        let table = [credits; 4];
        table[at]
    }
}

pub struct Boxed<T> {
    slot: Mutex<T>,
}

impl<T: Copy> Boxed<T> {
    pub fn get(&self) -> T {
        *self.slot.lock().expect("slot")
    }
}

pub fn by_reference(lock: &Mutex<u32>) -> u32 {
    *lock.lock().expect("lock")
}

pub fn by_arc() -> u32 {
    let lock = Arc::new(Mutex::new(1_u32));
    let value = *lock.lock().expect("lock");
    value
}

pub struct Open {
    pub state: Mutex<u32>,
}

impl Open {
    pub fn get(&self) -> u32 {
        *self.state.lock().expect("open")
    }
}

pub struct Lent {
    state: Mutex<u32>,
}

impl Lent {
    pub fn get(&self) -> u32 {
        *self.state.lock().expect("lent")
    }

    pub fn lend(&self) -> &Mutex<u32> {
        &self.state
    }
}

pub struct Outside {
    state: Mutex<u32>,
}

impl Outside {
    pub fn pause(&self) -> u32 {
        let st = self.state.lock().expect("outside");
        std::thread::yield_now();
        *st
    }
}

pub struct Closing {
    state: Mutex<u32>,
}

impl Closing {
    pub fn next(&self) -> Option<u32> {
        let st = self.state.lock().expect("closing");
        Some(*st).map(|value| value + 1)
    }
}

pub struct Dynamic {
    state: Mutex<u32>,
}

impl Dynamic {
    pub fn apply(&self, step: &dyn Fn(u32) -> u32) -> u32 {
        let st = self.state.lock().expect("dynamic");
        step(*st)
    }
}

struct Pending {
    next: Option<u32>,
}

pub struct Questioning {
    state: Mutex<Pending>,
}

impl Questioning {
    pub fn take(&self) -> Option<u32> {
        let st = self.state.lock().expect("questioning");
        let value = st.next?;
        Some(value)
    }
}

struct Noisy;

impl Drop for Noisy {
    fn drop(&mut self) {
        assert!(!std::thread::panicking(), "noisy");
    }
}

struct Named {
    name: Option<Noisy>,
}

pub struct Dropping {
    state: Mutex<Named>,
}

impl Dropping {
    pub fn clear(&self) {
        let mut st = self.state.lock().expect("dropping");
        st.name = None;
    }
}

async fn ready() {}

pub struct Awaiting {
    state: Mutex<u32>,
}

impl Awaiting {
    pub async fn wait(&self) -> u32 {
        let st = self.state.lock().expect("awaiting");
        ready().await;
        *st
    }
}

pub struct Returning {
    state: Mutex<u32>,
}

impl Returning {
    pub fn guard(&self) -> MutexGuard<'_, u32> {
        self.state.lock().expect("returning")
    }
}

struct Keeper<'a> {
    guard: MutexGuard<'a, u32>,
}

pub struct Storing {
    state: Mutex<u32>,
}

impl Storing {
    pub fn keep(&self) -> u32 {
        let guard = self.state.lock().expect("storing");
        let keeper = Keeper { guard };
        *keeper.guard
    }
}

pub struct Looping {
    state: Mutex<u32>,
}

impl Looping {
    pub fn spin(&self) -> u32 {
        let st = self.state.lock().expect("looping");
        let mut total = 0;
        for step in 0..*st {
            total += step;
        }
        total
    }
}

#[derive(Clone, Copy)]
struct Tick(u32);

impl Add for Tick {
    type Output = Tick;

    fn add(self, other: Tick) -> Tick {
        Tick(self.0.saturating_add(other.0))
    }
}

pub struct Operating {
    state: Mutex<Tick>,
}

impl Operating {
    pub fn double(&self) -> u32 {
        let st = self.state.lock().expect("operating");
        (*st + *st).0
    }
}

struct Gate {
    ready: bool,
}

pub struct Waiting {
    state: Mutex<Gate>,
    signal: Condvar,
}

impl Waiting {
    pub fn wait_ready(&self) {
        let mut st = self.state.lock().expect("waiting");
        while !st.ready {
            st = self.signal.wait(st).expect("waiting");
        }
    }

    pub fn open(&self) {
        let mut st = self.state.lock().expect("waiting");
        st.ready = true;
        drop(st);
        self.signal.notify_all();
    }
}

pub struct Binding {
    state: Mutex<Credit>,
}

impl Binding {
    pub fn peek(&self) -> u32 {
        self.state.lock().expect("binding").credits
    }

    pub fn bound(&self) -> u32 {
        let Self { state } = self;
        state.lock().expect("binding").credits
    }
}

pub fn opaque_panics() -> u32 {
    let lock = Arc::new(Mutex::new(vec![1_u32]));
    let values = lock.lock().expect("opaque panics");
    values[5]
}

pub struct Deferred {
    state: Mutex<u32>,
}

impl Deferred {
    pub fn run(&self) -> Option<u32> {
        let st = self.state.lock().expect("deferred");
        Some(*st).map(|value| value.checked_add(1).unwrap())
    }
}

pub struct Latent {
    state: Mutex<u32>,
}

fn late(value: u32) -> Option<u32> {
    Some(value).map(|inner| inner.checked_add(1).unwrap())
}

impl Latent {
    pub fn run(&self) -> Option<u32> {
        let st = self.state.lock().expect("latent");
        late(*st)
    }
}

macro_rules! must {
    ($value:expr) => {
        $value.unwrap()
    };
}

pub struct Macroed {
    state: Mutex<u32>,
}

impl Macroed {
    pub fn run(&self) -> u32 {
        let st = self.state.lock().expect("macroed");
        must!(Some(*st))
    }
}

/// Nothing under these locks can panic, and their data does not fit into an atomic.
pub struct Silent {
    name: Mutex<Option<String>>,
    lines: Mutex<Vec<String>>,
    lent: Mutex<Option<u32>>,
}

impl Silent {
    pub fn take_name(&self) -> Option<String> {
        let mut name = self.name.lock().unwrap();
        name.take()
    }

    pub fn clear_name(&self) {
        *self.name.lock().unwrap() = None;
    }

    pub fn has_name(&self) -> bool {
        self.name.lock().unwrap().as_ref().is_some()
    }

    pub fn drain(&self) -> Vec<String> {
        std::mem::take(&mut *self.lines.lock().unwrap())
    }

    pub fn swap(&self, lines: Vec<String>) -> Vec<String> {
        std::mem::replace(&mut *self.lines.lock().unwrap(), lines)
    }

    pub fn lent(&self) -> Option<u32> {
        copied(&self.lent)
    }
}

fn copied(lock: &Mutex<Option<u32>>) -> Option<u32> {
    *lock.lock().unwrap()
}

struct Tally {
    names: Vec<String>,
    hits: u32,
}

pub struct Tallies {
    direct: Mutex<Tally>,
    called: Mutex<Tally>,
}

fn next(hits: u32) -> u32 {
    hits + 1
}

impl Tallies {
    pub fn hit(&self) {
        self.direct.lock().unwrap().hits += 1;
    }

    pub fn names(&self) -> usize {
        self.direct.lock().unwrap().names.len()
    }

    pub fn hit_by_call(&self) {
        let mut tally = self.called.lock().unwrap();
        tally.hits = next(tally.hits);
    }
}

/// Locks that private functions take by reference.
pub struct Passed {
    counter: Mutex<u64>,
    checked: Mutex<u64>,
    left: Mutex<Option<u32>>,
    right: Mutex<Option<u32>>,
    kept: Mutex<Option<u32>>,
    named: Mutex<Option<u32>>,
    public: Mutex<Option<u32>>,
}

fn read_counter(lock: &Mutex<u64>) -> u64 {
    let guard = lock.lock().unwrap();
    *guard
}

fn either(lock: &Mutex<Option<u32>>) -> Option<u32> {
    *lock.lock().unwrap()
}

fn passes_on(lock: &Mutex<Option<u32>>) -> Option<u32> {
    let value = *lock.lock().unwrap();
    std::hint::black_box(lock);
    value
}

fn by_name(lock: &Mutex<Option<u32>>) -> Option<u32> {
    *lock.lock().unwrap()
}

pub fn from_outside(lock: &Mutex<Option<u32>>) -> Option<u32> {
    *lock.lock().unwrap()
}

impl Passed {
    pub fn count(&self) -> u64 {
        read_counter(&self.counter)
    }

    fn check(&self, lock: &Mutex<u64>) {
        let guard = lock.lock().unwrap();
        assert!(*guard < 100, "too many");
    }

    pub fn checked(&self) -> u64 {
        self.check(&self.checked);
        *self.checked.lock().unwrap()
    }

    pub fn either(&self) -> (Option<u32>, Option<u32>) {
        (either(&self.left), either(&self.right))
    }

    pub fn left(&self) -> Option<u32> {
        *self.left.lock().unwrap()
    }

    pub fn kept(&self) -> Option<u32> {
        passes_on(&self.kept)
    }

    pub fn named(&self, locks: &[Mutex<Option<u32>>]) -> usize {
        by_name(&self.named);
        locks.iter().filter_map(by_name).count()
    }

    pub fn public(&self) -> Option<u32> {
        from_outside(&self.public);
        *self.public.lock().unwrap()
    }
}
