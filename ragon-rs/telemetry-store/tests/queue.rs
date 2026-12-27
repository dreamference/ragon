//! Contract tests for [`ragon_telemetry_store::Queue`] and its batcher.
//!
//! 1. Bounds: never over 1 MiB or 2,048 records; the new record is refused when full, old ones stay
//!    in order; space comes back when a batch is taken.
//! 2. `offer` never waits, also while the consumer is stuck.
//! 3. A batch closes at 64 records, at 60 KiB, or after 1 s, whichever is first; an idle queue
//!    gives no empty batch.
//! 4. `close`: everything already offered comes out exactly once, then `None`; offers after `close`
//!    are refused; a `close` during a waiting `next_batch` wakes it.
//! 5. Several producers at once: accepted plus refused equals offered, and each accepted record
//!    comes out once.
//! 6. Dropping the waiting `next_batch` future loses no record (cancel safety).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use ragon_log::telemetry::otlp::{self, Message};
use ragon_log::telemetry::{ErrorKind, Operation, Outcome, Record, Severity, TraceContext};
use ragon_telemetry_store::{Full, Queue};
use tokio::sync::{Notify, oneshot};
use tokio::time::{Instant, advance, timeout};

const MAX_QUEUE_BYTES: usize = 1024 * 1024;
const MAX_QUEUE_RECORDS: usize = 2_048;
const BATCH_MAX_RECORDS: usize = 64;
const BATCH_MAX_BYTES: usize = 60 * 1024;
const BATCH_WINDOW: Duration = Duration::from_secs(1);
const IMMEDIATE_LIMIT: Duration = Duration::from_millis(50);
const STEP_LIMIT: Duration = Duration::from_secs(5);

fn small_record(seq: u64) -> Record {
    let op = Operation::registered("web", "web.submit").expect("registered operation");
    Record::event(op, Severity::Info, 1_000_000 + seq)
}

fn large_record(seq: u64) -> Record {
    let op = Operation::registered("app-server", "app-server.turn").expect("registered operation");
    let span = TraceContext::parse("00-0123456789abcdef0123456789abcdef-0123456789abcdef-01")
        .expect("valid traceparent");
    Record::event(op, Severity::Error, 10_000_000_000_000_000_000 + seq)
        .in_span(&span)
        .outcome(Outcome::Disconnected)
        .error_kind(ErrorKind::ResourceExhausted)
        .duration_ns(18_446_744_073_709_551_000)
        .bytes(18_446_744_073_709_551_000)
        .count(10_000_000_000_000_000_000 + seq)
        .attempt(4_294_967_295)
        .exportable(true)
}

fn tagged_record(producer: u32, seq: u64) -> Record {
    let op = Operation::registered("launcher", "cli.turn").expect("registered operation");
    Record::event(
        op,
        Severity::Info,
        1_700_000_000_000_000_000 + (u64::from(producer) << 32) + seq,
    )
    .attempt(producer + 1)
    .count(seq)
}

fn encoded_record_bytes(record: &Record) -> usize {
    otlp::encode(&Message::Record(record.clone())).len()
}

fn encoded_batch_line_bytes(records: &[Record]) -> usize {
    let (traces, logs) = otlp::encode_batch(records);
    traces.map_or(0, |s| s.len()) + logs.map_or(0, |s| s.len())
}

fn poll_once<F: Future>(fut: Pin<&mut F>) -> Poll<F::Output> {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    fut.poll(&mut cx)
}

async fn drain_all(queue: &Queue, max_batch_records: usize) -> Vec<Record> {
    let mut out = Vec::new();
    while let Some(batch) = timeout(STEP_LIMIT, queue.next_batch())
        .await
        .expect("next_batch timed out while draining closed queue")
    {
        assert!(
            !batch.records.is_empty(),
            "next_batch must never yield an empty batch"
        );
        assert!(
            batch.records.len() <= max_batch_records,
            "batch exceeded record cap ({max_batch_records}): {}",
            batch.records.len()
        );
        out.extend(batch.records);
    }
    out
}

/// Scope 1 (records): never over 2,048 records; new record refused when full, old ones stay in
/// FIFO order; space comes back as soon as a batch is taken.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn record_count_bound_refuses_new_keeps_fifo_order_and_reclaims_space() {
    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);
    let expected_first_wave: Vec<Record> =
        (0..MAX_QUEUE_RECORDS as u64).map(small_record).collect();
    assert!(
        expected_first_wave
            .iter()
            .map(encoded_record_bytes)
            .sum::<usize>()
            < MAX_QUEUE_BYTES,
        "small records must stay under 1 MiB so the 2,048-record cap is the active bound"
    );

    for (idx, rec) in expected_first_wave.iter().cloned().enumerate() {
        assert_eq!(
            queue.offer(rec),
            Ok(()),
            "record {idx} below 2,048 cap should be accepted"
        );
    }

    for extra in 0..16 {
        assert_eq!(
            queue.offer(small_record(10_000 + extra)),
            Err(Full),
            "offer above 2,048 waiting records must be refused with Full"
        );
    }

    let first_batch = timeout(IMMEDIATE_LIMIT, queue.next_batch())
        .await
        .expect("taking a full batch must not wait")
        .expect("queue with 2,048 records must yield a batch");
    let first_records = first_batch.records;
    assert_eq!(first_records.len(), BATCH_MAX_RECORDS);
    assert_eq!(
        first_records.as_slice(),
        &expected_first_wave[..BATCH_MAX_RECORDS],
        "first batch must preserve FIFO order without eviction"
    );

    let refill: Vec<Record> = (0..BATCH_MAX_RECORDS as u64)
        .map(|i| small_record(20_000 + i))
        .collect();
    for (idx, rec) in refill.iter().cloned().enumerate() {
        assert_eq!(
            queue.offer(rec),
            Ok(()),
            "taking 64 records must reclaim space for refill record {idx}"
        );
    }
    assert_eq!(
        queue.offer(small_record(99_999)),
        Err(Full),
        "queue must refuse again once refilled back to 2,048 records"
    );

    queue.close();
    let mut all = first_records;
    all.extend(drain_all(&queue, BATCH_MAX_RECORDS).await);

    let mut expected = expected_first_wave;
    expected.extend(refill);
    assert_eq!(
        all, expected,
        "every accepted record must emerge in strict FIFO order and refused records must be absent"
    );
}

/// Scope 1 (bytes): never over 1 MiB (or configured `max_bytes`); new record refused when full,
/// old ones stay in order; space in bytes comes back when a batch is taken.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn byte_bound_refuses_over_one_mib_keeps_order_and_reclaims_bytes() {
    let tiny = Queue::new(16, MAX_QUEUE_RECORDS);
    assert_eq!(
        tiny.offer(small_record(0)),
        Err(Full),
        "a single record exceeding max_bytes on an empty queue must be refused"
    );

    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);
    let mut accepted = Vec::new();
    let mut accepted_bytes = 0usize;
    let mut seq = 0u64;
    let first_refused_bytes;

    loop {
        let rec = large_record(seq);
        let rec_bytes = encoded_record_bytes(&rec);
        match queue.offer(rec.clone()) {
            Ok(()) => {
                accepted_bytes += rec_bytes;
                accepted.push(rec);
                seq += 1;
                assert!(
                    accepted.len() < MAX_QUEUE_RECORDS,
                    "large records must hit the 1 MiB byte bound before 2,048 records"
                );
            }
            Err(Full) => {
                first_refused_bytes = rec_bytes;
                break;
            }
        }
    }

    assert!(accepted.len() > BATCH_MAX_RECORDS);
    assert!(
        accepted_bytes <= MAX_QUEUE_BYTES,
        "queued bytes ({accepted_bytes}) must never exceed 1 MiB ({MAX_QUEUE_BYTES})"
    );
    assert!(
        accepted_bytes + first_refused_bytes > MAX_QUEUE_BYTES,
        "queue refused early before reaching 1 MiB: queued={accepted_bytes}, next={first_refused_bytes}"
    );

    for extra in 0..8 {
        assert_eq!(
            queue.offer(large_record(50_000 + extra)),
            Err(Full),
            "subsequent large records while at 1 MiB must be refused"
        );
    }

    let first_batch = timeout(IMMEDIATE_LIMIT, queue.next_batch())
        .await
        .expect("next_batch must not wait on full queue")
        .expect("full queue must yield a batch");
    let popped = first_batch.records;
    let popped_len = popped.len();
    assert!(popped_len > 0);
    assert_eq!(popped.as_slice(), &accepted[..popped_len]);

    let mut refilled = Vec::new();
    for i in 0..popped_len as u64 {
        let rec = large_record(80_000 + i);
        if queue.offer(rec.clone()).is_ok() {
            refilled.push(rec);
        } else {
            break;
        }
    }
    assert_eq!(
        refilled.len(),
        popped_len,
        "taking a batch of equal-sized records must reclaim byte room for the same count"
    );
    assert_eq!(
        queue.offer(large_record(90_000)),
        Err(Full),
        "queue must refuse once byte budget reaches 1 MiB again"
    );

    queue.close();
    let mut drained = popped;
    drained.extend(drain_all(&queue, BATCH_MAX_RECORDS).await);

    let mut expected = accepted;
    expected.extend(refilled);
    assert_eq!(
        drained, expected,
        "accepted records must stay in exact FIFO order across byte-bound refusal and refill"
    );
}

/// Scope 2: `offer` never waits, even while the consumer is stuck holding an un-dropped `Batch`
/// and parked without polling `next_batch`.
#[tokio::test(flavor = "current_thread")]
async fn offer_never_waits_even_while_consumer_is_stuck() {
    let queue = Arc::new(Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS));

    for i in 0..BATCH_MAX_RECORDS as u64 {
        assert_eq!(queue.offer(small_record(i)), Ok(()));
    }
    let held_batch = timeout(STEP_LIMIT, queue.next_batch())
        .await
        .expect("initial batch must not hang")
        .expect("initial 64 records must form a batch");

    let mut parked_consumer = Box::pin(queue.next_batch());
    assert!(poll_once(parked_consumer.as_mut()).is_pending());

    let q_for_thread = Arc::clone(&queue);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let mut ok = 0usize;
        let mut full = 0usize;
        for i in 0..(MAX_QUEUE_RECORDS + 1_024) as u64 {
            match q_for_thread.offer(small_record(10_000 + i)) {
                Ok(()) => ok += 1,
                Err(Full) => full += 1,
            }
        }
        let _ = done_tx.send((ok, full, start.elapsed()));
    });

    let (ok, full, elapsed) = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("offer blocked while consumer was stuck holding a batch and not polling");
    handle.join().expect("producer thread panicked");

    assert_eq!(
        ok, MAX_QUEUE_RECORDS,
        "held batch must not tie up queue slots"
    );
    assert_eq!(full, 1_024);
    assert!(
        elapsed < Duration::from_secs(1),
        "3,072 non-blocking offers took unexpectedly long: {elapsed:?}"
    );
    drop(parked_consumer);
    drop(held_batch);
}

/// Scope 3a: a batch closes immediately at 64 records without advancing the 1 s clock.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn batch_closes_at_64_records_immediately_without_waiting_for_timer() {
    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);
    let t0 = Instant::now();

    let sent: Vec<Record> = (0..65).map(small_record).collect();
    for rec in &sent {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }

    let first = timeout(IMMEDIATE_LIMIT, queue.next_batch())
        .await
        .expect("64-record batch must resolve without advancing paused clock")
        .expect("batch expected")
        .records;
    assert_eq!(
        Instant::now(),
        t0,
        "64-record batch must close before the 1 s timer advances"
    );
    assert_eq!(first.len(), BATCH_MAX_RECORDS);
    assert_eq!(first.as_slice(), &sent[..BATCH_MAX_RECORDS]);

    let mut second_fut = Box::pin(queue.next_batch());
    assert!(
        poll_once(second_fut.as_mut()).is_pending(),
        "65th record alone (< 64 records, < 60 KiB, 0 ms elapsed) must wait for more records or 1 s"
    );

    let more: Vec<Record> = (65..128).map(small_record).collect();
    for rec in &more {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }
    let second = timeout(IMMEDIATE_LIMIT, second_fut)
        .await
        .expect("reaching 64 waiting records must wake and close immediately")
        .expect("batch expected")
        .records;
    assert_eq!(Instant::now(), t0);
    assert_eq!(second.len(), BATCH_MAX_RECORDS);
    assert_eq!(second[0], sent[64]);
    assert_eq!(&second[1..], more.as_slice());
}

/// Scope 3b: a batch closes at 60 KiB before reaching the record cap and before 1 s.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn batch_closes_at_60_kib_before_record_cap_or_one_second() {
    let t0 = Instant::now();

    // Maximal valid Record weighs 919 B (`otlp::encode`), so 63 records = 57,897 B (< 60 KiB).
    // Raising `batch_max_records` to 128 isolates the exact 60 KiB (61,440 B) byte ceiling.
    let queue_60k =
        Queue::with_batch_limits(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS, BATCH_MAX_BYTES, 128);
    let sent_100: Vec<Record> = (0..100).map(large_record).collect();
    for rec in &sent_100 {
        assert_eq!(queue_60k.offer(rec.clone()), Ok(()));
    }

    let first_60k = timeout(IMMEDIATE_LIMIT, queue_60k.next_batch())
        .await
        .expect("100 large records (> 60 KiB, < 128 records) must close batch immediately")
        .expect("batch expected")
        .records;
    assert_eq!(Instant::now(), t0);
    assert!(
        !first_60k.is_empty() && first_60k.len() < sent_100.len(),
        "60 KiB cap must close batch before 100 records, got {}",
        first_60k.len()
    );

    let single_now: usize = first_60k.iter().map(encoded_record_bytes).sum();
    let single_next = single_now + encoded_record_bytes(&sent_100[first_60k.len()]);
    let lines_now = encoded_batch_line_bytes(&first_60k);
    let lines_next = encoded_batch_line_bytes(&sent_100[..=first_60k.len()]);
    let exact_by_record = single_now <= BATCH_MAX_BYTES && single_next > BATCH_MAX_BYTES;
    let exact_by_lines = lines_now <= BATCH_MAX_BYTES && lines_next > BATCH_MAX_BYTES;
    assert!(
        exact_by_record || exact_by_lines,
        "batch must close right at 60 KiB ({BATCH_MAX_BYTES} B): record_bytes={single_now}..{single_next}, line_bytes={lines_now}..{lines_next}"
    );
    assert_eq!(first_60k.as_slice(), &sent_100[..first_60k.len()]);

    queue_60k.close();
    let mut all_100 = first_60k;
    all_100.extend(drain_all(&queue_60k, 128).await);
    assert_eq!(
        all_100, sent_100,
        "records past the 60 KiB cut must stay in order for the next batch"
    );

    // Also verify default `Queue::new` does not close prematurely below 60 KiB at 63 large records (57,897 B).
    let default_q = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);
    let t1 = Instant::now();
    for rec in &sent_100[..63] {
        assert_eq!(default_q.offer(rec.clone()), Ok(()));
    }
    let mut default_fut = Box::pin(default_q.next_batch());
    assert!(
        poll_once(default_fut.as_mut()).is_pending(),
        "63 large records (57,897 B < 60 KiB) must not close early on default Queue::new"
    );
    assert_eq!(default_q.offer(sent_100[63].clone()), Ok(()));
    let full_64 = timeout(IMMEDIATE_LIMIT, default_fut)
        .await
        .expect("64th large record must close default Queue::new batch immediately")
        .expect("batch expected")
        .records;
    assert_eq!(Instant::now(), t1);
    assert_eq!(full_64.len(), BATCH_MAX_RECORDS);
}

/// Scope 3c & 3d: a partial batch closes after 1 s, and an idle queue never emits an empty batch.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn batch_closes_after_one_second_and_idle_queue_emits_no_empty_batch() {
    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);

    {
        let mut idle_fut = Box::pin(queue.next_batch());
        assert!(poll_once(idle_fut.as_mut()).is_pending());
        for secs in [1, 5, 60] {
            advance(Duration::from_secs(secs)).await;
            tokio::task::yield_now().await;
            assert!(
                poll_once(idle_fut.as_mut()).is_pending(),
                "idle queue must not emit an empty batch or None after {secs}s"
            );
        }
    }

    let wave1: Vec<Record> = (0..5).map(small_record).collect();
    for rec in &wave1[..3] {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }

    let mut batch_fut = Box::pin(queue.next_batch());
    assert!(poll_once(batch_fut.as_mut()).is_pending());

    advance(Duration::from_millis(500)).await;
    tokio::task::yield_now().await;
    assert!(
        poll_once(batch_fut.as_mut()).is_pending(),
        "partial batch must not close at 500 ms"
    );

    for rec in &wave1[3..] {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }
    advance(Duration::from_millis(499)).await;
    tokio::task::yield_now().await;
    assert!(
        poll_once(batch_fut.as_mut()).is_pending(),
        "partial batch must not close at 999 ms"
    );

    advance(Duration::from_millis(1)).await;
    let t_at_1s = Instant::now();
    let got1 = timeout(IMMEDIATE_LIMIT, batch_fut)
        .await
        .expect("partial batch must close at 1,000 ms without resetting timer on later offers")
        .expect("batch expected")
        .records;
    assert_eq!(Instant::now(), t_at_1s);
    assert_eq!(got1, wave1);

    {
        let mut post_idle = Box::pin(queue.next_batch());
        advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        assert!(
            poll_once(post_idle.as_mut()).is_pending(),
            "queue returning to idle must not emit an empty batch"
        );

        let after_idle = small_record(99);
        assert_eq!(queue.offer(after_idle.clone()), Ok(()));
        advance(Duration::from_millis(999)).await;
        tokio::task::yield_now().await;
        assert!(
            poll_once(post_idle.as_mut()).is_pending(),
            "record offered after idle period must get a fresh 1 s batch window, not a stale tick"
        );

        advance(Duration::from_millis(1)).await;
        let t_post = Instant::now();
        let got2 = timeout(IMMEDIATE_LIMIT, post_idle)
            .await
            .expect("post-idle batch must close after 1 s")
            .expect("batch expected")
            .records;
        assert_eq!(Instant::now(), t_post);
        assert_eq!(got2, vec![after_idle]);
    }
}

/// Scope 4a & 4b: `close` drains everything already offered exactly once (including final partial
/// batch without waiting 1 s), then yields `None`, and refuses all offers after `close`.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn close_drains_all_offered_records_once_then_none_and_refuses_later_offers() {
    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);
    let t0 = Instant::now();
    let offered: Vec<Record> = (0..150).map(small_record).collect();
    for rec in &offered {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }

    queue.close();
    assert_eq!(
        queue.offer(small_record(9_000)),
        Err(Full),
        "offer right after close must be refused"
    );

    let drained = drain_all(&queue, BATCH_MAX_RECORDS).await;
    assert_eq!(
        Instant::now(),
        t0,
        "close must flush remaining partial batch without waiting for the 1 s timer"
    );
    assert_eq!(
        drained, offered,
        "every pre-close accepted record must emerge once in FIFO order"
    );

    assert!(
        timeout(IMMEDIATE_LIMIT, queue.next_batch())
            .await
            .expect("repeated next_batch after close must not hang")
            .is_none(),
        "next_batch after draining closed queue must stay None"
    );
    assert_eq!(
        queue.offer(small_record(9_001)),
        Err(Full),
        "offer on an empty closed queue must still be refused"
    );
}

/// Scope 4c: `close` during a waiting `next_batch` wakes it immediately (returning `None` if
/// empty, or flushing the buffered partial batch and then `None`).
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn close_wakes_waiting_next_batch_on_empty_and_partial_queue() {
    let empty_queue = Arc::new(Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS));
    let t0 = Instant::now();
    let mut empty_wait = Box::pin(empty_queue.next_batch());
    assert!(poll_once(empty_wait.as_mut()).is_pending());

    empty_queue.close();
    let empty_out = timeout(IMMEDIATE_LIMIT, empty_wait)
        .await
        .expect("close must immediately wake a waiting next_batch on an empty queue");
    assert_eq!(Instant::now(), t0);
    assert!(empty_out.is_none());

    let partial_queue = Arc::new(Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS));
    let expected: Vec<Record> = (0..7).map(small_record).collect();
    for rec in &expected {
        assert_eq!(partial_queue.offer(rec.clone()), Ok(()));
    }
    let mut partial_wait = Box::pin(partial_queue.next_batch());
    assert!(poll_once(partial_wait.as_mut()).is_pending());

    advance(Duration::from_millis(50)).await;
    let t_close = Instant::now();
    assert!(poll_once(partial_wait.as_mut()).is_pending());

    partial_queue.close();
    let flushed = timeout(IMMEDIATE_LIMIT, partial_wait)
        .await
        .expect("close must immediately wake partial waiting next_batch without waiting for 1 s")
        .expect("buffered records must flush before None")
        .records;
    assert_eq!(Instant::now(), t_close);
    assert_eq!(flushed, expected);
    assert!(
        timeout(IMMEDIATE_LIMIT, partial_queue.next_batch())
            .await
            .expect("post-flush next_batch must not hang")
            .is_none()
    );
    assert_eq!(Instant::now(), t_close);
}

/// Scope 5: several producers at once: accepted + refused == offered, and every accepted record
/// comes out once.
#[tokio::test(flavor = "current_thread")]
async fn concurrent_producers_conserve_every_record_and_deliver_accepted_once() {
    const PRODUCERS: u32 = 8;
    const PER_PRODUCER: u64 = 500;
    const TOTAL_OFFERED: usize = (PRODUCERS as usize) * (PER_PRODUCER as usize);

    let queue = Arc::new(Queue::new(MAX_QUEUE_BYTES, 128));
    let barrier = Arc::new(Barrier::new(PRODUCERS as usize + 1));
    let saw_refusal = Arc::new(AtomicBool::new(false));
    let consume_go = Arc::new(Notify::new());

    let mut producer_handles = Vec::new();
    for p in 0..PRODUCERS {
        let q = Arc::clone(&queue);
        let b = Arc::clone(&barrier);
        let saw = Arc::clone(&saw_refusal);
        let go = Arc::clone(&consume_go);
        producer_handles.push(std::thread::spawn(move || {
            b.wait();
            let mut accepted = Vec::new();
            let mut refused = 0usize;
            for seq in 0..PER_PRODUCER {
                let rec = tagged_record(p, seq);
                match q.offer(rec.clone()) {
                    Ok(()) => accepted.push((p, seq, rec)),
                    Err(Full) => {
                        refused += 1;
                        if !saw.swap(true, Ordering::Relaxed) {
                            go.notify_one();
                        }
                    }
                }
            }
            go.notify_one();
            (accepted, refused)
        }));
    }

    let (join_tx, join_rx) = oneshot::channel();
    let q_close = Arc::clone(&queue);
    std::thread::spawn(move || {
        barrier.wait();
        let mut results = Vec::with_capacity(PRODUCERS as usize);
        for handle in producer_handles {
            results.push(handle.join().expect("producer thread panicked"));
        }
        q_close.close();
        let _ = join_tx.send(results);
    });

    let _ = timeout(Duration::from_millis(200), consume_go.notified()).await;

    let delivered = timeout(Duration::from_secs(10), async {
        let mut out = Vec::new();
        while let Some(batch) = queue.next_batch().await {
            assert!(!batch.records.is_empty());
            assert!(batch.records.len() <= BATCH_MAX_RECORDS);
            out.extend(batch.records);
        }
        out
    })
    .await
    .expect("consumer timed out draining concurrent queue");

    let producer_results = timeout(STEP_LIMIT, join_rx)
        .await
        .expect("producer joiner timed out")
        .expect("producer joiner dropped");

    let mut accepted_records = Vec::new();
    let mut accepted_keys = HashSet::new();
    let mut expected_by_producer: HashMap<String, Vec<String>> = HashMap::new();
    let mut total_refused = 0usize;

    for (acc, refused) in producer_results {
        total_refused += refused;
        for (p, seq, rec) in acc {
            assert!(accepted_keys.insert((p, seq)));
            let json = rec.to_json();
            expected_by_producer
                .entry(format!("p{}", p + 1))
                .or_default()
                .push(json.clone());
            accepted_records.push(json);
        }
    }

    assert_eq!(
        accepted_records.len() + total_refused,
        TOTAL_OFFERED,
        "accepted + refused must equal total offered"
    );
    assert!(
        !accepted_records.is_empty() && total_refused > 0,
        "contention fixture must exercise both accepts ({}) and refusals ({total_refused})",
        accepted_records.len()
    );
    assert_eq!(
        delivered.len(),
        accepted_records.len(),
        "every accepted record must come out once (delivered={}, accepted={})",
        delivered.len(),
        accepted_records.len()
    );

    let mut remaining: HashMap<String, usize> = HashMap::new();
    for key in &accepted_records {
        *remaining.entry(key.clone()).or_default() += 1;
    }
    let mut delivered_by_producer: HashMap<String, Vec<String>> = HashMap::new();
    for rec in &delivered {
        let key = rec.to_json();
        let entry = remaining
            .get_mut(&key)
            .unwrap_or_else(|| panic!("delivered a record that was never accepted: {key}"));
        assert!(*entry > 0, "record delivered more than once: {key}");
        *entry -= 1;

        let parsed: serde_json::Value = serde_json::from_str(&key).expect("valid record json");
        let attempt = parsed["attempt"].as_u64().expect("attempt tag");
        delivered_by_producer
            .entry(format!("p{attempt}"))
            .or_default()
            .push(key);
    }
    assert!(remaining.values().all(|&n| n == 0));
    assert_eq!(
        delivered_by_producer, expected_by_producer,
        "each producer's accepted records must preserve relative FIFO order"
    );
}

/// Scope 6: dropping a waiting `next_batch` future loses no record and loses no wakeup (cancel
/// safety).
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn dropping_waiting_next_batch_future_loses_no_record() {
    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);

    let first_ten: Vec<Record> = (0..10).map(small_record).collect();
    for rec in &first_ten {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }

    {
        let mut cancelled_1 = Box::pin(queue.next_batch());
        assert!(
            poll_once(cancelled_1.as_mut()).is_pending(),
            "10 records at t=0 must wait for batch threshold or 1 s"
        );
    }

    advance(Duration::from_millis(400)).await;
    let next_five: Vec<Record> = (10..15).map(small_record).collect();
    for rec in &next_five {
        assert_eq!(queue.offer(rec.clone()), Ok(()));
    }

    {
        let mut cancelled_2 = Box::pin(queue.next_batch());
        assert!(poll_once(cancelled_2.as_mut()).is_pending());
    }

    advance(BATCH_WINDOW).await;
    let batch1 = timeout(IMMEDIATE_LIMIT, queue.next_batch())
        .await
        .expect("next_batch after two cancelled futures must not hang")
        .expect("15 records must emerge after 1 s")
        .records;
    let mut expected_15 = first_ten;
    expected_15.extend(next_five);
    assert_eq!(
        batch1, expected_15,
        "cancelling waiting next_batch futures must lose none of the 15 queued records"
    );

    let full_batch_records: Vec<Record> = (100..164).map(small_record).collect();
    let t_before_drop = Instant::now();
    {
        let mut unpolled_after_wake = Box::pin(queue.next_batch());
        assert!(
            poll_once(unpolled_after_wake.as_mut()).is_pending(),
            "empty queue must park waiter"
        );
        for rec in &full_batch_records {
            assert_eq!(queue.offer(rec.clone()), Ok(()));
        }
    }

    let recovered = timeout(IMMEDIATE_LIMIT, queue.next_batch())
        .await
        .expect("dropping a woken-but-unpolled next_batch future must not lose readiness")
        .expect("64 offered records must yield a batch")
        .records;
    assert_eq!(Instant::now(), t_before_drop);
    assert_eq!(recovered, full_batch_records);

    for i in 0..MAX_QUEUE_RECORDS as u64 {
        assert_eq!(
            queue.offer(small_record(50_000 + i)),
            Ok(()),
            "cancelled futures must not leak queue capacity (slot {i})"
        );
    }
}

/// Scope 3b, the edge: a record that is over the batch's byte limit by itself is a batch of its own. It
/// is not held back, and no empty batch comes out in its place.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_record_over_the_batch_bytes_is_a_batch_of_its_own() {
    let records: Vec<Record> = (0..3).map(large_record).collect();
    let batch_max_bytes = encoded_record_bytes(&records[0]) - 1;
    let queue = Queue::with_batch_limits(
        MAX_QUEUE_BYTES,
        MAX_QUEUE_RECORDS,
        batch_max_bytes,
        BATCH_MAX_RECORDS,
    );
    for record in &records {
        assert_eq!(queue.offer(record.clone()), Ok(()));
    }
    for record in &records {
        let batch = timeout(IMMEDIATE_LIMIT, queue.next_batch())
            .await
            .expect("a batch over its byte limit does not wait for others")
            .expect("batch expected");
        assert_eq!(batch.records, std::slice::from_ref(record));
    }
}

/// Scope 3c, the late writer: a batch ends with its second also when nobody took it in time. What was
/// offered at the deadline or after it belongs to the next batch, which has its own second.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_batch_taken_late_has_only_the_records_of_its_second() {
    let queue = Queue::new(MAX_QUEUE_BYTES, MAX_QUEUE_RECORDS);
    let records: Vec<Record> = (0..3).map(small_record).collect();
    assert_eq!(queue.offer(records[0].clone()), Ok(()));
    advance(BATCH_WINDOW - Duration::from_millis(1)).await;
    assert_eq!(queue.offer(records[1].clone()), Ok(()));
    advance(Duration::from_millis(1)).await;
    let deadline = Instant::now();
    assert_eq!(queue.offer(records[2].clone()), Ok(()));

    let late = timeout(IMMEDIATE_LIMIT, queue.next_batch())
        .await
        .expect("a batch whose second is over comes at once")
        .expect("batch expected");
    assert_eq!(late.records, records[..2]);
    let next = timeout(STEP_LIMIT, queue.next_batch())
        .await
        .expect("the record after the deadline comes with the next batch")
        .expect("batch expected");
    assert_eq!(next.records, records[2..]);
    assert_eq!(Instant::now(), deadline + BATCH_WINDOW);
}

/// A batch limit of zero would give out batches with nothing in them, which is how a closed queue ends:
/// such a queue cannot be made.
#[test]
fn a_batch_limit_of_zero_is_refused() {
    for (batch_max_bytes, batch_max_records) in [(0, BATCH_MAX_RECORDS), (BATCH_MAX_BYTES, 0)] {
        let made = std::panic::catch_unwind(|| {
            Queue::with_batch_limits(
                MAX_QUEUE_BYTES,
                MAX_QUEUE_RECORDS,
                batch_max_bytes,
                batch_max_records,
            )
        });
        assert!(
            made.is_err(),
            "limits of {batch_max_bytes} bytes and {batch_max_records} records"
        );
    }
}
