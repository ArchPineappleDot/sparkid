//! Unit tests that need `IdGenerator`'s private state: putting the counter or
//! timestamp cache into a specific state, or reading it back. Tests that only
//! need the public API live in `tests/test_sparkid.rs`.

use super::*;

use std::format;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::string::String;

const ALL_MAX_COUNTER_HEAD: [u8; COUNTER_HEAD_CHAR_COUNT] = [MAX_INDEX; COUNTER_HEAD_CHAR_COUNT];
const ALL_FIRST_COUNTER_HEAD: [u8; COUNTER_HEAD_CHAR_COUNT] =
    [FIRST_INDEX; COUNTER_HEAD_CHAR_COUNT];
/// Times a rejected call is retried to show the panic leaves no partial state.
const RETRY_COUNT: usize = 3;

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Puts the generator at `timestamp` with the counter one step from overflow.
/// Leaves `counter_seeded` false, so follow it with `increment_carry`: a
/// `next_id_at` call would reseed instead of overflowing.
fn prime_counter_at_max(generator: &mut IdGenerator, timestamp: u64) {
    generator.timestamp_cache_ms = timestamp;
    generator.encode_timestamp(timestamp);
    generator.counter_head = ALL_MAX_COUNTER_HEAD;
    generator.counter_tail = MAX_INDEX;
}

// ---------------------------------------------------------------------------
// Timestamp encoding
// ---------------------------------------------------------------------------

#[test]
fn test_encode_preserves_counter_head() {
    let counter_head = [33, 34, 35, 36, 37]; // a b c d e
    let mut generator = IdGenerator::new();
    generator.counter_head = counter_head;
    generator.encode_timestamp(12345);
    assert_eq!(generator.counter_head, counter_head);
}

#[test]
#[should_panic(expected = "Timestamp out of range")]
fn test_encode_timestamp_above_max_panics() {
    let mut generator = IdGenerator::new();
    generator.encode_timestamp(MAX_TIMESTAMP + 1);
}

#[test]
#[should_panic(expected = "Timestamp out of range")]
fn test_counter_overflow_at_max_timestamp_panics() {
    let mut generator = IdGenerator::new();
    prime_counter_at_max(&mut generator, MAX_TIMESTAMP);
    generator.increment_carry();
}

// A panic past MAX_TIMESTAMP must leave the generator untouched, so the same
// input panics again on retry (never a stale or regressed ID). The generator
// stays reachable after a panic via catch_unwind, a `thread_local!`, or PyO3's
// PanicException.

/// Asserts that `next_id_at` panics with the out-of-range message for `MAX_TIMESTAMP + 1`.
fn assert_next_id_at_panics_past_max(generator: &mut IdGenerator, timestamp_ms: u64) {
    let payload = catch_unwind(AssertUnwindSafe(|| generator.next_id_at(timestamp_ms)))
        .expect_err("expected a panic");
    let message = payload
        .downcast_ref::<String>()
        .expect("panic payload should be a formatted String");
    let expected = format!("Timestamp out of range: {} ", MAX_TIMESTAMP + 1);
    assert!(
        message.starts_with(&expected),
        "unexpected panic message: {message}"
    );
}

#[test]
fn test_small_jump_past_max_panics_on_every_retry() {
    let near_max = MAX_TIMESTAMP - 3;
    let mut generator = IdGenerator::new();
    let before = generator.next_id_at(near_max);
    for _ in 0..RETRY_COUNT {
        assert_next_id_at_panics_past_max(&mut generator, MAX_TIMESTAMP + 1);
    }
    assert_eq!(generator.timestamp_cache_ms, near_max);
    let after = generator.next_id_at(near_max);
    assert_eq!(after.timestamp_ms(), near_max);
    assert!(after.as_str() > before.as_str());
    // Force a counter-head carry, which rebuilds the prefix from the cached
    // packed timestamp, to catch a partially-carried packed value.
    generator.counter_head = ALL_FIRST_COUNTER_HEAD;
    generator.counter_tail = MAX_INDEX;
    assert_eq!(generator.next_id_at(near_max).timestamp_ms(), near_max);
}

#[test]
fn test_counter_overflow_at_max_timestamp_panics_on_every_retry() {
    let mut generator = IdGenerator::new();
    generator.next_id_at(MAX_TIMESTAMP);
    generator.counter_head = ALL_MAX_COUNTER_HEAD;
    generator.counter_tail = MAX_INDEX;
    for _ in 0..RETRY_COUNT {
        assert_next_id_at_panics_past_max(&mut generator, MAX_TIMESTAMP);
    }
    assert_eq!(generator.timestamp_cache_ms, MAX_TIMESTAMP);
    assert_eq!(generator.counter_head, ALL_MAX_COUNTER_HEAD);
    assert_eq!(generator.counter_tail, MAX_INDEX);
}

// ---------------------------------------------------------------------------
// Counter carry
// ---------------------------------------------------------------------------

#[test]
fn test_single_carry() {
    let mut generator = IdGenerator::new();
    generator.counter_head = [9, 9, 9, 9, 9]; // AAAAA
    generator.counter_tail = MAX_INDEX; // z

    generator.increment_carry();

    assert_eq!(generator.counter_tail, FIRST_INDEX); // 1
    assert_eq!(generator.counter_head, [9, 9, 9, 9, 10]); // AAAAB
}

#[test]
fn test_cascading_carry() {
    let mut generator = IdGenerator::new();
    generator.counter_head = [9, 9, MAX_INDEX, MAX_INDEX, MAX_INDEX]; // AAzzz
    generator.counter_tail = MAX_INDEX; // z

    generator.increment_carry();

    assert_eq!(generator.counter_tail, FIRST_INDEX); // 1
    assert_eq!(generator.counter_head, [9, 10, 0, 0, 0]); // AB111
}

#[test]
fn test_full_overflow_bumps_timestamp() {
    let mut generator = IdGenerator::new();
    let timestamp = current_time_ms();
    prime_counter_at_max(&mut generator, timestamp);

    generator.increment_carry();

    assert_eq!(generator.timestamp_cache_ms, timestamp + 1);
}

#[test]
fn test_full_overflow_produces_valid_id() {
    let mut generator = IdGenerator::new();
    let timestamp = current_time_ms();
    prime_counter_at_max(&mut generator, timestamp);

    generator.increment_carry();

    // The cache is now ahead of `timestamp`, so this increments the counter
    // of the freshly reseeded millisecond instead of reseeding again.
    let id = generator.next_id_at(timestamp);
    assert_eq!(id.timestamp_ms(), timestamp + 1);
    // from_u128 rejects any field outside 0-57.
    assert_eq!(SparkId::from_u128(id.as_u128()), Ok(id));
    assert_eq!(id.as_str().len(), ID_LENGTH);
    assert!(id.as_str().bytes().all(|byte| ALPHABET.contains(&byte)));
}

#[test]
fn test_carry_maintains_monotonicity() {
    const ID_COUNT: usize = 5;
    let mut generator = IdGenerator::new();
    let timestamp = current_time_ms();
    generator.next_id_at(timestamp); // seeds the counter
    generator.counter_tail = MAX_INDEX - 1; // y
    let mut previous = generator.next_id_at(timestamp); // tail z, so the next ID carries
    for _ in 1..ID_COUNT {
        let id = generator.next_id_at(timestamp);
        assert!(id > previous, "{id} not greater than {previous}");
        previous = id;
    }
}

// ---------------------------------------------------------------------------
// Random tail
// ---------------------------------------------------------------------------

#[test]
fn test_random_chunk_split_is_bijective() {
    // Several candidates are carved out of each group of 3 RNG bytes, so
    // per-character uniformity alone would not catch two candidates sharing
    // bits. Exhaustively check that the 4 fields reassemble every 24-bit
    // input exactly: disjoint fields covering all bits means each candidate
    // is uniform over 0-63 and independent of its siblings.
    // Spelled out instead of reusing the production constants, so the test
    // also pins the 3-bytes-to-4-candidates layout.
    const BITS_PER_CANDIDATE: u32 = 6;
    const CANDIDATES_PER_CHUNK: usize = 4;
    const CANDIDATE_LIMIT: u32 = 1 << BITS_PER_CANDIDATE;
    const WORD_COUNT: u32 = 1 << (BITS_PER_CANDIDATE * CANDIDATES_PER_CHUNK as u32);
    for word in 0..WORD_COUNT {
        let [_, high, middle, low] = word.to_be_bytes();
        let chunk_word = random_chunk_word(&[high, middle, low]);
        let reassembled = (0..CANDIDATES_PER_CHUNK).fold(0u32, |accumulator, index| {
            let candidate = random_candidate(chunk_word, index) as u32;
            assert!(
                candidate < CANDIDATE_LIMIT,
                "candidate {candidate} exceeds {BITS_PER_CANDIDATE} bits"
            );
            (accumulator << BITS_PER_CANDIDATE) | candidate
        });
        assert_eq!(
            reassembled, word,
            "split of {word:#08x} lost or duplicated bits"
        );
    }
}

#[test]
fn test_refill_produces_valid_chars() {
    let mut generator = IdGenerator::new();
    generator.refill_random();
    for &index in &generator.random_buffer[..generator.random_count] {
        assert!(
            index <= MAX_INDEX,
            "invalid index in random buffer: {index}"
        );
    }
}

#[test]
fn test_expected_yield() {
    let mut generator = IdGenerator::new();
    // Ramp up to a full-size batch so the ratio is measured on
    // RANDOM_BATCH_SIZE candidates (small batches are too noisy for the band).
    while generator.random_batch_size < RANDOM_BATCH_SIZE {
        generator.refill_random();
    }
    generator.refill_random();
    // 58 of 64 candidates (~0.906) are accepted on average.
    const EXPECTED_YIELD: core::ops::Range<f64> = 0.80..0.98;
    let ratio = generator.random_count as f64 / RANDOM_BATCH_SIZE as f64;
    assert!(
        EXPECTED_YIELD.contains(&ratio),
        "unexpected yield ratio: {ratio}"
    );
}

#[test]
fn test_random_batch_ramps_up() {
    // A fresh generator starts with a small batch (cheap first ID) and
    // doubles each refill until it reaches the full batch size, then stays.
    // Buffers grow with the batch rather than being allocated full-size.
    let mut generator = IdGenerator::new();
    let mut expected = INITIAL_RANDOM_BATCH_SIZE;
    assert!(expected < RANDOM_BATCH_SIZE);
    while expected < RANDOM_BATCH_SIZE {
        assert_eq!(generator.random_batch_size, expected);
        generator.refill_random();
        assert_eq!(generator.random_buffer.len(), expected);
        expected *= 2;
    }
    for _ in 0..3 {
        generator.refill_random();
        assert_eq!(generator.random_buffer.len(), RANDOM_BATCH_SIZE);
        assert_eq!(generator.random_batch_size, RANDOM_BATCH_SIZE);
    }
}

// Far beyond the wall clock but well inside the encodable range.
const FAR_FUTURE_TIMESTAMP_MS: u64 = MAX_TIMESTAMP / 2;

/// Deterministic check that the reset discards the old state: a generator
/// pushed into the far future keeps issuing far-future IDs (clock regression
/// only bumps the counter), while a fresh one follows the clock.
#[test]
fn test_reset_thread_local_replaces_generator_state() {
    LOCAL_GEN.with(|generator| generator.borrow_mut().next_id_at(FAR_FUTURE_TIMESTAMP_MS));
    assert_eq!(SparkId::new().timestamp_ms(), FAR_FUTURE_TIMESTAMP_MS);

    SparkId::reset_thread_local();
    assert!(SparkId::new().timestamp_ms() < FAR_FUTURE_TIMESTAMP_MS);
}
