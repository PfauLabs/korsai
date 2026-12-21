pub struct Builder {
    ci: bool,
}

impl Builder {
    pub fn new() -> Self {
        Self { ci: false }
    }

    pub fn case_insensitive(&mut self, yes: bool) -> &mut Self {
        self.ci = yes;
        self
    }

    pub fn is_ci(&self) -> bool {
        self.ci
    }
}

pub struct Config<C> {
    lenient: bool,
    marker: core::marker::PhantomData<C>,
}

impl<C> Config<C> {
    pub fn new() -> Self {
        Self {
            lenient: false,
            marker: core::marker::PhantomData,
        }
    }

    pub fn lenient(mut self, yes: bool) -> Config<C> {
        self.lenient = yes;
        self
    }

    pub fn is_lenient(&self) -> bool {
        self.lenient
    }
}

pub struct Settings {
    verbose: bool,
    color: bool,
    strict: bool,
}

impl Settings {
    pub fn new() -> Self {
        Self {
            verbose: false,
            color: false,
            strict: false,
        }
    }

    pub fn set_verbose(&mut self, v: bool) {
        self.verbose = v;
    }

    pub fn color(&mut self, enabled: bool) {
        self.color = enabled;
    }

    pub fn strict(&mut self, yes: bool) {
        self.strict = yes;
    }

    pub fn summary(&self) -> u8 {
        u8::from(self.verbose) + u8::from(self.color) + u8::from(self.strict)
    }
}

pub struct Scene;

impl Scene {
    pub fn draw(&self, wireframe: bool) -> u8 {
        u8::from(wireframe)
    }
}

pub struct Engine {
    ticks: u8,
}

impl Engine {
    pub fn new() -> Self {
        Self { ticks: 0 }
    }

    pub fn run(&mut self, fast: bool) {
        self.ticks = self.ticks.saturating_add(u8::from(fast));
    }

    pub fn ticks(&self) -> u8 {
        self.ticks
    }
}

pub fn free_fn(flag: bool) -> u8 {
    u8::from(flag)
}

pub fn drive() -> u8 {
    let mut b = Builder::new();
    b.case_insensitive(true);
    let c = Config::<u8>::new().lenient(true);
    let mut s = Settings::new();
    s.set_verbose(true);
    s.color(false);
    s.strict(true);
    let mut e = Engine::new();
    e.run(true);
    u8::from(b.is_ci())
        + u8::from(c.is_lenient())
        + s.summary()
        + Scene.draw(true)
        + e.ticks()
        + free_fn(false)
}
