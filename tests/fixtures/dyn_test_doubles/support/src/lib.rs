use app::{App, FakeIndex};

pub fn app_with_hits(found: usize) -> App {
    let mut app = App::new("");
    app.index = Box::new(FakeIndex { found });
    app
}
