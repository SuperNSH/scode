//! Runtime self-test for ADR-0010 crash-hook ownership. Kept in its own
//! test binary (single test) so installing a temporary panic hook
//! cannot interfere with other tests running in parallel threads.

#[cfg(feature = "fff")]
use scode_index::FffIndex;

#[cfg(feature = "fff")]
#[test]
fn hooks_unchanged_after_fff_init() {
    FffIndex::self_test_hooks_unchanged().expect("hooks unchanged");
}
