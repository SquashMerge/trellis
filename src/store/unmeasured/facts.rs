//! #1820: what a probe derives from the whole text of a Rust document, kept so that a
//! question reads and lexes a document version once, however many passes it makes, and the
//! next question not at all. A fact depends only on the bytes, which its key hashes, and on
//! this build's scanner, whose version the key does not name: keep the memo in memory only,
//! never on disk.
use super::*;

/// The most bytes of facts a store keeps for later questions. A fact is a few hundred bytes.
pub(crate) const MEMO_BYTES: usize = 16 << 20;

/// Facts by source content hash, the oldest dropped first past `limit` bytes.
struct Bounded<V> {
    entries: BTreeMap<String, (V, usize)>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
    limit: usize,
}

impl<V: Clone> Bounded<V> {
    fn new(limit: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            order: Default::default(),
            bytes: 0,
            limit,
        }
    }

    fn get(&self, hash: &str) -> Option<V> {
        self.entries.get(hash).map(|(value, _)| value.clone())
    }

    fn insert(&mut self, hash: &str, value: V, bytes: usize) {
        // The key is held twice, with its two strings' and the entry's own sizes.
        let bytes = bytes + 2 * (hash.len() + std::mem::size_of::<String>()) + 48;
        if bytes > self.limit || self.entries.contains_key(hash) {
            return;
        }
        while self.bytes + bytes > self.limit {
            let Some((_, dropped)) = self
                .order
                .pop_front()
                .and_then(|oldest| self.entries.remove(&oldest))
            else {
                break;
            };
            self.bytes -= dropped;
        }
        self.entries.insert(hash.to_owned(), (value, bytes));
        self.order.push_back(hash.to_owned());
        self.bytes += bytes;
    }
}

/// The two facts, each kept under its own half of the bound: they are asked for apart.
pub(crate) struct Memo {
    identities: Bounded<Arc<Identity>>,
    renames: Bounded<Option<usize>>,
    /// Whole texts read to compute a fact.
    reads: usize,
}

impl Memo {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            identities: Bounded::new(limit / 2),
            renames: Bounded::new(limit / 2),
            reads: 0,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn reads(&self) -> usize {
        self.reads
    }

    /// Keep at most `limit` bytes from now on, starting empty.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn limit(&mut self, limit: usize) {
        *self = Self {
            reads: self.reads,
            ..Self::new(limit)
        };
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn bytes(&self) -> usize {
        self.identities.bytes + self.renames.bytes
    }
}

/// The facts one response reads: its own, which hold for all of its passes whatever the
/// shared memo drops, and the store's. Each fact is shared as soon as it is known, so a
/// question that runs out of time leaves its work to the next.
pub(crate) struct Facts {
    own: std::cell::RefCell<Memo>,
    shared: Arc<Mutex<Memo>>,
}

impl Facts {
    pub(crate) fn new(shared: Arc<Mutex<Memo>>) -> Self {
        Self {
            own: std::cell::RefCell::new(Memo::new(usize::MAX)),
            shared,
        }
    }

    fn fact<V: Clone>(
        &self,
        hash: &str,
        kind: impl Fn(&mut Memo) -> &mut Bounded<V>,
        size: impl Fn(&V) -> usize,
        compute: impl FnOnce() -> Result<V>,
    ) -> Result<V> {
        if let Some(value) = kind(&mut self.own.borrow_mut()).get(hash) {
            return Ok(value);
        }
        let shared = || self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let known = kind(&mut shared()).get(hash);
        let value = match known {
            Some(value) => value,
            None => {
                let value = compute()?;
                let mut shared = shared();
                shared.reads += 1;
                kind(&mut shared).insert(hash, value.clone(), size(&value));
                value
            }
        };
        kind(&mut self.own.borrow_mut()).insert(hash, value.clone(), size(&value));
        Ok(value)
    }

    /// The [`Identity`] of the text whose content hash is `hash`.
    pub(super) fn identity(
        &self,
        hash: &str,
        compute: impl FnOnce() -> Result<Identity>,
    ) -> Result<Arc<Identity>> {
        self.fact(
            hash,
            |memo| &mut memo.identities,
            |identity| identity.bytes(),
            || compute().map(Arc::new),
        )
    }

    /// Where the text whose content hash is `hash` renames `include` ([`include_rename`]).
    pub(super) fn rename(
        &self,
        hash: &str,
        compute: impl FnOnce() -> Result<Option<usize>>,
    ) -> Result<Option<usize>> {
        self.fact(hash, |memo| &mut memo.renames, |_| 16, compute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(facts: &Facts, hash: &str, reads: &std::cell::Cell<usize>) -> Option<usize> {
        facts
            .rename(hash, || {
                reads.set(reads.get() + 1);
                Ok(Some(hash.len()))
            })
            .unwrap()
    }

    /// A fact is known to the next response as soon as it is computed, whatever becomes of
    /// the response that computed it, and never answers for other content.
    #[test]
    fn a_fact_is_shared_at_once_by_content() {
        let shared = Arc::new(Mutex::new(Memo::new(MEMO_BYTES)));
        let reads = std::cell::Cell::new(0);
        let first = Facts::new(shared.clone());
        assert_eq!(ask(&first, "a", &reads), Some(1));
        // It then runs out of time.
        assert!(first.rename("bb", || anyhow::bail!("deadline")).is_err());
        let second = Facts::new(shared.clone());
        assert_eq!(ask(&second, "a", &reads), Some(1));
        assert_eq!(reads.get(), 1);
        assert_eq!(ask(&second, "bb", &reads), Some(2));
        assert_eq!(reads.get(), 2);
        assert_eq!(shared.lock().unwrap().reads, 2);
    }

    /// The shared memo stays within its bound, dropping the oldest; a response keeps what it
    /// has read, however small the shared memo is.
    #[test]
    fn the_memo_is_bounded_and_a_response_keeps_its_facts() {
        let hashes: Vec<String> = (0..100).map(|n| format!("{n:064}")).collect();
        for (limit, kept) in [(0, 0), (4096, 2048 / 240), (MEMO_BYTES, 100)] {
            let shared = Arc::new(Mutex::new(Memo::new(limit)));
            let reads = std::cell::Cell::new(0);
            let facts = Facts::new(shared.clone());
            for _ in 0..2 {
                for hash in &hashes {
                    assert_eq!(ask(&facts, hash, &reads), Some(64));
                }
            }
            assert_eq!(reads.get(), 100, "{limit}");
            let memo = shared.lock().unwrap();
            assert!(memo.renames.bytes <= limit / 2);
            assert_eq!(memo.renames.entries.len(), kept, "{limit}");
            assert_eq!(memo.renames.order.len(), kept);
            assert!(kept == 0 || memo.renames.get(&hashes[99]).is_some());
        }
    }
}
