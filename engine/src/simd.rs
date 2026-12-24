//! Processor instructions that plain Rust has no word for.

/// Asks the processor to fetch the memory of `value` into its cache, because
/// it is about to be read. Memory outside the cache takes longer to answer
/// than a whole position takes to search, so asking early pays off. It is
/// only a hint: nothing the program can see changes.
#[inline(always)]
pub(crate) fn prefetch<T>(value: &T) {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
        // SAFETY: the instruction belongs to SSE, which every x86-64
        // processor has. It accepts any address and never faults.
        #[allow(unsafe_code)]
        unsafe {
            _mm_prefetch::<_MM_HINT_T0>(std::ptr::from_ref(value).cast());
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = value;
}
