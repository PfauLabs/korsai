use app::{App, FakeStore, LinePrinter, NoMail, PagePrinter, Printer, Queue, VecQueue};

fn boxed<Q: Queue + 'static>(queue: Q) -> Box<dyn Queue> {
    Box::new(queue)
}

#[test]
fn doubles_fill_the_fields() {
    let mut app = support::app_with_hits(3);
    app.store = Box::new(FakeStore { items: 2 });
    app.mailer = Box::new(NoMail);
    app.queue = boxed(VecQueue { jobs: vec![1] });
    assert_eq!(app.total(), 8);
}

#[test]
fn printers_count() {
    let mut app = App::new("");
    app.printer = Box::new(PagePrinter { pages: 4 });
    assert_eq!(app.printer.print(), 4);
    assert_eq!(LinePrinter { lines: 5 }.print(), 5);
}
