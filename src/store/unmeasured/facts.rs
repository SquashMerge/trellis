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

    /// Whether the [`Identity`] of the text whose content hash is `hash` is known; this
    /// response then keeps it.
    pub(super) fn knows_identity(&self, hash: &str) -> bool {
        let mut own = self.own.borrow_mut();
        if own.identities.get(hash).is_some() {
            return true;
        }
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Some(identity) = shared.identities.get(hash) else {
            return false;
        };
        let bytes = identity.bytes();
        own.identities.insert(hash, identity, bytes);
        true
    }

    /// Compute the [`Identity`] of each of `texts`, by content hash, on at most `workers`
    /// threads. `check` runs after each one. Every one that was started is shared, also when
    /// `check` ends the rest.
    pub(super) fn identities(
        &self,
        texts: &[(String, Vec<u8>)],
        workers: usize,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let shared = &*self.shared;
        let compute = |_, (hash, text): &(String, Vec<u8>)| {
            let identity = Arc::new(Identity::of(text));
            let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.reads += 1;
            shared
                .identities
                .insert(hash, identity.clone(), identity.bytes());
            identity
        };
        crate::parallel::map_ordered_streaming(
            texts,
            workers,
            2 * workers,
            &std::sync::atomic::AtomicBool::new(false),
            compute,
            |index, identity| {
                let bytes = identity.bytes();
                let hash = &texts[index].0;
                self.own
                    .borrow_mut()
                    .identities
                    .insert(hash, identity, bytes);
                check()
            },
        )?;
        Ok(())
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

    /// Computed on several threads, each identity is the one a single computation gives, also
    /// for a text that comes twice.
    #[test]
    fn identities_computed_together_are_the_single_ones() {
        let mut texts: Vec<(String, Vec<u8>)> = [
            include_str!("facts.rs"),
            include_str!("macros.rs"),
            "macro_rules! println { ($x:tt) => { mod m {} } }\nfn f() { println!(a); }\n",
            "use other::include;\nfn f() { include!(\"a.rs\"); }\n",
            "",
        ]
        .iter()
        .enumerate()
        .map(|(n, text)| (n.to_string(), text.as_bytes().to_vec()))
        .collect();
        texts.push(texts[0].clone());
        for workers in [1, 4] {
            let facts = Facts::new(Arc::new(Mutex::new(Memo::new(MEMO_BYTES))));
            assert!(!facts.knows_identity("0"));
            facts.identities(&texts, workers, &|| Ok(())).unwrap();
            for (hash, text) in &texts {
                assert!(facts.knows_identity(hash));
                let known = facts.identity(hash, || unreachable!()).unwrap();
                assert_eq!(*known, Identity::of(text), "{hash}");
            }
        }
    }

    /// A question that runs out of time while identities are computed leaves the finished ones
    /// to the next question, which computes only the others.
    #[test]
    fn identities_finished_before_the_deadline_are_kept() {
        let texts: Vec<_> = (0..64)
            .map(|n| (n.to_string(), format!("fn f{n}() {{}}").into_bytes()))
            .collect();
        let shared = Arc::new(Mutex::new(Memo::new(MEMO_BYTES)));
        let first = Facts::new(shared.clone());
        let late = || anyhow::bail!("deadline");
        assert!(first.identities(&texts, 2, &late).is_err());
        let next = Facts::new(shared.clone());
        let (known, left): (Vec<_>, Vec<_>) = texts
            .into_iter()
            .partition(|(hash, _)| next.knows_identity(hash));
        // The first one, and at most the window behind it.
        assert!((1..=5).contains(&known.len()), "{}", known.len());
        assert_eq!(shared.lock().unwrap().reads, known.len());
        next.identities(&left, 2, &|| Ok(())).unwrap();
        assert_eq!(shared.lock().unwrap().reads, 64);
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
