//! A long read-only array whose memory the program that reads it may choose: the texels of a planet's maps and tiles run to
//! hundreds of megabytes, which a long-running host can keep in a mapped file instead of its own memory.

use std::ops::Deref;
use std::sync::Arc;

/// The array, wherever it is. Made from a `Vec`, or from whatever the host keeps arrays in.
#[derive(Clone)]
pub struct Texels<T>(Arc<dyn Deref<Target = [T]> + Send + Sync>);

impl<T> Texels<T> {
    /// The array as `store` keeps it.
    pub fn kept_in(store: impl Deref<Target = [T]> + Send + Sync + 'static) -> Self {
        Self(Arc::new(store))
    }
}

impl<T: Send + Sync + 'static> From<Vec<T>> for Texels<T> {
    fn from(texels: Vec<T>) -> Self {
        Self::kept_in(texels)
    }
}

impl<T> Deref for Texels<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T: PartialEq> PartialEq for Texels<T> {
    fn eq(&self, other: &Self) -> bool {
        self.deref() == other.deref()
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Texels<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_array_reads_the_same_wherever_it_is_kept() {
        let own = Texels::from(vec![1u16, 2, 3]);
        let elsewhere = Texels::kept_in(vec![1u16, 2, 3].into_boxed_slice());
        assert_eq!((&own[..], &elsewhere.clone()[..]), (&[1u16, 2, 3][..], &[1u16, 2, 3][..]));
    }
}
