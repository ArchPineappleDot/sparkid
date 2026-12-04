//! Fork safety: a child process inherits a copy of every generator, so it
//! must reset them or it can generate the same IDs as its parent.
//!
//! Runs without the libtest harness (`harness = false` in Cargo.toml) so the
//! process is single-threaded when it forks. In a multi-threaded process the
//! child may only call async-signal-safe functions, and generating IDs
//! allocates. `fork` and friends are declared inline rather than adding a
//! test dependency.

fn main() {
    #[cfg(unix)]
    unix::run();
}

#[cfg(unix)]
mod unix {
    use sparkid::{IdGenerator, SparkId};
    use std::collections::HashSet;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::raw::c_int;
    use std::os::unix::io::FromRawFd;

    extern "C" {
        fn fork() -> c_int;
        fn pipe(file_descriptors: *mut c_int) -> c_int;
        fn waitpid(process_id: c_int, status: *mut c_int, options: c_int) -> c_int;
        fn _exit(status: c_int) -> !;
    }

    const ID_COUNT: usize = 1000;
    // `SparkId::to_bytes` is the big-endian `u128`.
    const ID_BYTE_COUNT: usize = std::mem::size_of::<u128>();
    const FIXED_TIMESTAMP_MS: u64 = 1_700_000_000_000;
    // `waitpid` reports a status of 0 only for a child that called `_exit(0)`.
    const CHILD_SUCCESS_STATUS: c_int = 0;
    const CHILD_FAILURE_STATUS: c_int = 1;

    pub fn run() {
        fork_without_reset_duplicates_ids();
        fork_with_replaced_generator_generates_distinct_ids();
        fork_with_reset_thread_local_generates_distinct_ids();
    }

    /// Fork, run `generate` in both processes (`is_child` tells them apart),
    /// and return `(parent_ids, child_ids)`.
    ///
    /// The child streams its IDs to the parent through a pipe and leaves with
    /// `_exit`, so it never returns into `main` or runs exit hooks.
    fn fork_and_collect(
        generate: impl FnOnce(bool) -> Vec<SparkId>,
    ) -> (Vec<SparkId>, Vec<SparkId>) {
        let mut file_descriptors: [c_int; 2] = [0; 2];
        assert_eq!(
            unsafe { pipe(file_descriptors.as_mut_ptr()) },
            0,
            "pipe failed"
        );
        // Own both ends before forking so every path closes them.
        let mut reader = unsafe { File::from_raw_fd(file_descriptors[0]) };
        let mut writer = unsafe { File::from_raw_fd(file_descriptors[1]) };

        let process_id = unsafe { fork() };
        assert!(process_id >= 0, "fork failed");

        if process_id == 0 {
            drop(reader);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for id in generate(true) {
                    writer.write_all(&id.to_bytes()).unwrap();
                }
            }));
            let status = if result.is_ok() {
                CHILD_SUCCESS_STATUS
            } else {
                CHILD_FAILURE_STATUS
            };
            unsafe { _exit(status) };
        }

        drop(writer);
        let parent_ids = generate(false);

        // Read everything before waiting, so the child never blocks on a full pipe.
        let mut child_bytes = Vec::new();
        reader.read_to_end(&mut child_bytes).unwrap();

        let mut status: c_int = 0;
        assert_eq!(
            unsafe { waitpid(process_id, &mut status, 0) },
            process_id,
            "waitpid failed"
        );
        assert_eq!(status, CHILD_SUCCESS_STATUS, "child process failed");

        let child_ids: Vec<SparkId> = child_bytes
            .chunks_exact(ID_BYTE_COUNT)
            .map(|bytes| SparkId::from_bytes(bytes.try_into().unwrap()).unwrap())
            .collect();
        assert_eq!(child_ids.len(), ID_COUNT);
        (parent_ids, child_ids)
    }

    fn shared_id_count(first: &[SparkId], second: &[SparkId]) -> usize {
        let first: HashSet<&SparkId> = first.iter().collect();
        second.iter().filter(|id| first.contains(id)).count()
    }

    fn ids_at_fixed_timestamp(generator: &mut IdGenerator) -> Vec<SparkId> {
        (0..ID_COUNT)
            .map(|_| generator.next_id_at(FIXED_TIMESTAMP_MS))
            .collect()
    }

    /// Control: proves the hazard is real and that the harness detects it.
    /// A fixed timestamp makes parent and child take identical paths, so
    /// without a reset every ID matches.
    fn fork_without_reset_duplicates_ids() {
        let mut generator = IdGenerator::new();
        generator.next_id_at(FIXED_TIMESTAMP_MS);

        let (parent_ids, child_ids) = fork_and_collect(|_| ids_at_fixed_timestamp(&mut generator));
        assert_eq!(parent_ids, child_ids);
    }

    fn fork_with_replaced_generator_generates_distinct_ids() {
        let mut generator = IdGenerator::new();
        generator.next_id_at(FIXED_TIMESTAMP_MS);

        let (parent_ids, child_ids) = fork_and_collect(|is_child| {
            if is_child {
                generator = IdGenerator::new();
            }
            ids_at_fixed_timestamp(&mut generator)
        });
        assert_eq!(shared_id_count(&parent_ids, &child_ids), 0);
    }

    /// End-to-end check of the thread-local reset across a real fork.
    /// `SparkId::new()` reads the wall clock, so this alone doesn't reliably
    /// catch a no-op reset (parent and child may land in different
    /// milliseconds); the unit test in `generator.rs` covers that
    /// deterministically.
    fn fork_with_reset_thread_local_generates_distinct_ids() {
        // Warm up the thread-local generator so the child inherits real state.
        SparkId::new();

        let (parent_ids, child_ids) = fork_and_collect(|is_child| {
            if is_child {
                SparkId::reset_thread_local();
            }
            (0..ID_COUNT).map(|_| SparkId::new()).collect()
        });
        assert_eq!(shared_id_count(&parent_ids, &child_ids), 0);
    }
}
