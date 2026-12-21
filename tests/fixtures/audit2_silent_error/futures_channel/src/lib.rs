#[derive(Debug)]
pub struct Canceled;

pub struct Receiver<T>(std::marker::PhantomData<T>);

impl<T> Receiver<T> {
    pub fn recv(&mut self) -> Result<T, Canceled> {
        Err(Canceled)
    }
}
