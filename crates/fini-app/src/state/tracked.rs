//! A value that says when it may have changed.

use fini_core::rev::Rev;
use std::ops::{Deref, DerefMut};

/// Every way to write to the value goes through `DerefMut` or puts a new
/// `Tracked` in its place, and both change [`Tracked::rev`]. So a number kept
/// from it can't outlive a change that somebody forgot to announce.
#[derive(Clone, PartialEq, Default)]
pub struct Tracked<T> {
    value: T,
    rev: Rev,
}

impl<T> Tracked<T> {
    pub fn rev(&self) -> u64 {
        self.rev.id()
    }
}

/// Prints as the value alone: the revision differs between equal values.
impl<T: std::fmt::Debug> std::fmt::Debug for Tracked<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.value.fmt(f)
    }
}

impl<T> From<T> for Tracked<T> {
    fn from(value: T) -> Self {
        Tracked { value, rev: Rev::default() }
    }
}

impl<T> Deref for Tracked<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.rev.bump();
        &mut self.value
    }
}

impl<'a, T> IntoIterator for &'a Tracked<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}
