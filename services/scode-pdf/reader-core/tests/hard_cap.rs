//! The counting allocator's hard cap (`memtag::set_hard_cap`): past it every allocation fails,
//! whatever asks for it. A loop that never reads its cancel token then aborts on the failed
//! allocation (which the host sees as a fault and quarantines) instead of growing until the OOM
//! killer picks a victim. `try_reserve` is how a test observes the refusal without aborting.

#[global_allocator]
static ALLOC: reader_core::memtag::Counting = reader_core::memtag::Counting;

#[test]
fn allocations_past_the_hard_cap_fail_instead_of_taking_the_machine_down() {
    const CAP: usize = 64 << 20;
    const STEP: usize = 8 << 20;
    reader_core::memtag::set_hard_cap(CAP);
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut refused = 0;
    for _ in 0..12 {
        let mut block = Vec::<u8>::new();
        match block.try_reserve_exact(STEP) {
            Ok(()) => {
                block.extend(std::iter::repeat_n(0u8, STEP));
                held.push(block);
            }
            Err(_) => refused += 1,
        }
    }
    assert!(refused >= 1, "12 x 8 MiB never met a 64 MiB cap");
    assert!(
        held.len() <= CAP / STEP,
        "{} blocks held under a cap of {CAP} bytes",
        held.len()
    );
    assert!(
        reader_core::memtag::live_bytes() <= CAP as isize,
        "{} bytes live",
        reader_core::memtag::live_bytes()
    );
    drop(held);
    let mut again = Vec::<u8>::new();
    assert!(
        again.try_reserve_exact(STEP).is_ok(),
        "freed memory is available again"
    );
    reader_core::memtag::set_hard_cap(usize::MAX);
}
