pub mod sync {
    pub mod mpsc {
        #[derive(Debug)]
        pub struct SendTimeoutError<T>(pub T);

        pub struct Sender<T>(std::marker::PhantomData<T>);

        impl<T> Sender<T> {
            pub fn send_timeout(&self, value: T) -> Result<(), SendTimeoutError<T>> {
                Err(SendTimeoutError(value))
            }
        }
    }

    pub mod oneshot {
        #[derive(Debug)]
        pub struct RecvError;

        pub struct Receiver<T>(std::marker::PhantomData<T>);

        impl<T> Receiver<T> {
            pub fn recv(&mut self) -> Result<T, RecvError> {
                Err(RecvError)
            }
        }
    }
}
