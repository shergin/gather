//! An observer that takes notes of the work it is told of.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use manifold_engine::{Observer, Span, Work};

/// The pieces of work that an observer was told of, each as `Effect User.name 3`, and whether it
/// has ended.
#[derive(Default)]
pub struct Seen(Mutex<Vec<(String, bool)>>);

impl Seen {
    /// Those that started since this was last asked. All of them have ended.
    #[track_caller]
    pub fn take(&self) -> Vec<String> {
        assert_eq!(self.open(), [""; 0], "some work has not ended");
        std::mem::take(&mut *self.0.lock().unwrap()).into_iter().map(|(work, _)| work).collect()
    }

    /// Those that go on.
    pub fn open(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().filter(|(_, ended)| !ended).map(|(work, _)| work.clone()).collect()
    }
}

impl Observer for Seen {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let mut seen = self.0.lock().unwrap();
        seen.push((format!("{:?} {} {}", work.kind, work.name, work.size), false));
        Some(Arc::new(Piece { seen: self, number: seen.len() - 1 }))
    }
}

struct Piece<'s> {
    seen: &'s Seen,
    number: usize,
}

impl Span for Piece<'_> {}

impl Drop for Piece<'_> {
    fn drop(&mut self) {
        // A test that has failed is not to fail twice.
        if let Ok(mut seen) = self.seen.0.lock() {
            seen[self.number].1 = true;
        }
    }
}
