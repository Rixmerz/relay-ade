//! The primary selection: what Linux terminals paste on a middle click, set
//! by selecting text. It is apart from the clipboard Ctrl+C fills.
//!
//! Where the system has none (macOS), Relay's own last selection stands in.
//! Tests keep one per test: they must not touch the desktop's.

#[cfg(not(test))]
pub use worker::{read, set};

#[cfg(test)]
thread_local! {
    static SELECTION: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

#[cfg(test)]
pub fn set(text: String) {
    SELECTION.set(text);
}

#[cfg(test)]
pub fn read(then: impl FnOnce(String) + Send + 'static) {
    then(SELECTION.with_borrow(Clone::clone));
}

#[cfg(not(test))]
mod worker {
    use super::backend;
    use std::sync::{OnceLock, mpsc};

    enum Job {
        Set(String),
        Read(Box<dyn FnOnce(String) + Send>),
    }

    /// Another program answers a read, whenever it likes: it happens on a thread
    /// of its own, never on the window's. The thread also keeps the selection
    /// alive for the programs that ask for it.
    fn worker() -> &'static mpsc::Sender<Job> {
        static WORKER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
        WORKER.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut selection = backend::Selection::default();
                for job in rx {
                    match job {
                        Job::Set(text) => selection.set(text),
                        Job::Read(then) => {
                            if let Some(text) = selection.get().filter(|t| !t.is_empty()) {
                                then(text);
                            }
                        }
                    }
                }
            });
            tx
        })
    }

    fn send(job: Job) {
        if worker().send(job).is_err() {
            log::warn!("the primary selection thread is gone");
        }
    }

    pub fn set(text: String) {
        send(Job::Set(text));
    }

    /// Calls `then` with the selection, on another thread; never when it is empty.
    pub fn read(then: impl FnOnce(String) + Send + 'static) {
        send(Job::Read(Box::new(then)));
    }
}

#[cfg(all(target_os = "linux", not(test)))]
mod backend {
    use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind, SetExtLinux};

    #[derive(Default)]
    pub struct Selection(Option<Clipboard>);

    impl Selection {
        fn clipboard(&mut self) -> Option<&mut Clipboard> {
            if self.0.is_none() {
                self.0 = Clipboard::new()
                    .inspect_err(|e| log::warn!("no primary selection: {e}"))
                    .ok();
            }
            self.0.as_mut()
        }

        pub fn set(&mut self, text: String) {
            let Some(c) = self.clipboard() else { return };
            if let Err(e) = c.set().clipboard(LinuxClipboardKind::Primary).text(text) {
                log::warn!("could not set the primary selection: {e}");
            }
        }

        pub fn get(&mut self) -> Option<String> {
            self.clipboard()?
                .get()
                .clipboard(LinuxClipboardKind::Primary)
                .text()
                .inspect_err(|e| log::debug!("primary selection: {e}"))
                .ok()
        }
    }
}

#[cfg(all(not(target_os = "linux"), not(test)))]
mod backend {
    #[derive(Default)]
    pub struct Selection(String);

    impl Selection {
        pub fn set(&mut self, text: String) {
            self.0 = text;
        }

        pub fn get(&mut self) -> Option<String> {
            Some(self.0.clone())
        }
    }
}
