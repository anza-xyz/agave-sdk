#![cfg(target_os = "linux")]
mod common;

use {
    crate::common::{
        TEST_CONFIG, TEST_EVENT, TestContext, TestContextBuilder, TestEvent, assert_is_empty,
    },
    agave_event_system::{
        StreamConfig, event,
        publisher::{PublishError, Publisher},
        subscriber::{
            BatchItem, DecodedMessage, Dynamic, RecvTimeoutError, StreamBatch, StreamExplorer,
            TryRecvError, Typed,
        },
    },
    rstest::rstest,
    std::{
        assert_matches,
        num::NonZeroUsize,
        ops::Range,
        time::{Duration, Instant},
    },
    wincode_dynamic::Value,
};

fn context() -> TestContext {
    TestContextBuilder::new()
        .with_policy_enabling_all_streams()
        .build()
}

fn cap(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn publish_values(tx: &mut Publisher<TestEvent>, values: Range<u64>) {
    for value in values {
        tx.publish(&TestEvent { value }).unwrap();
    }
}

fn values(batch: &StreamBatch<'_, Typed<TestEvent>>) -> Vec<u64> {
    batch
        .iter()
        .map(|item| item.decode().unwrap().value)
        .collect()
}

#[test]
fn batch_timeout_returns_a_single_pending_message() {
    let ctx = context();
    let (mut tx, mut rx) = ctx.create_stream_with_subscriber::<TestEvent>();
    assert_matches!(rx.try_recv_batch(cap(4)), Err(TryRecvError::Empty));
    let timeout = Duration::from_millis(1);
    let start = Instant::now();
    assert_matches!(
        rx.recv_batch_timeout(cap(4), timeout),
        Err(RecvTimeoutError)
    );
    assert!(start.elapsed() >= timeout);

    tx.publish(&TEST_EVENT).unwrap();
    let batch = rx.recv_batch_timeout(cap(4), Duration::ZERO).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch.get(0).unwrap().decode().unwrap(), TEST_EVENT);
}

#[test]
fn partial_iteration_consumes_the_whole_reservation_and_wraps() {
    let ctx = context();
    let (factory, mut rx) = ctx.create_stream_factory_with_subscriber::<TestEvent>(StreamConfig {
        capacity: 4,
        ..TEST_CONFIG
    });
    let mut tx = factory.try_create_publisher().unwrap();
    publish_values(&mut tx, 0..4);
    {
        let b = rx.try_recv_batch(cap(3)).unwrap();
        assert_eq!(b.iter().len(), 3);
        assert_eq!(b.get(0).unwrap().decode().unwrap().value, 0);
        assert!(b.get(3).is_none() && b.get(usize::MAX).is_none());
        assert_matches!(tx.publish(&TEST_EVENT), Err(PublishError::FailedToSend));
        assert_eq!(b.lane_metadata().rejected_items(), 1);
        assert_eq!(b.get(0).unwrap().decode().unwrap().value, 0);
        // Leave 1 and 2 unread. Only 3 remains after drop.
    }
    publish_values(&mut tx, 4..7);
    let b = rx.try_recv_batch(cap(32)).unwrap();
    assert_eq!(values(&b), [3, 4, 5, 6]);
    drop(b);
    assert_matches!(rx.try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn dropping_an_unread_batch_consumes_exactly_the_reservation() {
    let ctx = context();
    let (mut tx, mut rx) = ctx.create_stream_with_subscriber::<TestEvent>();
    publish_values(&mut tx, 0..4);

    drop(rx.try_recv_batch(cap(3)).unwrap());
    assert_eq!(rx.try_recv().unwrap().decode().unwrap().value, 3);
    assert_is_empty([&mut rx]);
}

#[cfg(panic = "unwind")]
#[test]
fn unwinding_during_iteration_consumes_the_unread_suffix() {
    use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};

    struct StopIteration;

    let ctx = context();
    let (mut tx, mut rx) = ctx.create_stream_with_subscriber::<TestEvent>();
    publish_values(&mut tx, 0..4);

    let panic = catch_unwind(AssertUnwindSafe(|| {
        let batch = rx.try_recv_batch(cap(3)).unwrap();
        let first = batch.iter().next().unwrap();
        assert_eq!(first.decode().unwrap().value, 0);
        panic_any(StopIteration);
    }))
    .unwrap_err();
    // A failed assertion or decode inside the closure must still fail the test.
    assert!(panic.is::<StopIteration>());
    assert_eq!(rx.try_recv().unwrap().decode().unwrap().value, 3);
    assert_is_empty([&mut rx]);
}

#[rstest]
#[case::one_at_a_time(1)]
#[case::multiple_items(3)]
fn scalar_and_batch_reads_share_one_cursor(#[case] limit: usize) {
    let ctx = context();
    let (mut tx, mut rx) = ctx.create_stream_with_subscriber::<TestEvent>();
    publish_values(&mut tx, 0..5);

    assert_eq!(rx.try_recv().unwrap().decode().unwrap().value, 0);
    for expected in [1, 2, 3].chunks(limit) {
        let batch = rx.try_recv_batch(cap(limit)).unwrap();
        assert_eq!(values(&batch), expected);
    }
    assert_eq!(rx.try_recv().unwrap().decode().unwrap().value, 4);
    assert_is_empty([&mut rx]);
}

#[test]
fn maximum_limit_only_reserves_published_items() {
    let ctx = context();
    let (mut tx, mut rx) = ctx.create_stream_with_subscriber::<TestEvent>();
    publish_values(&mut tx, 0..2);

    let batch = rx.try_recv_batch(NonZeroUsize::MAX).unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(values(&batch), [0, 1]);
    drop(batch);
    tx.publish(&TEST_EVENT).unwrap();
    assert_eq!(rx.try_recv().unwrap().decode().unwrap(), TEST_EVENT);
    assert_is_empty([&mut rx]);
}

#[test]
fn slow_subscriber_protects_unread_cells_after_fast_subscriber_drops_batch() {
    let ctx = context();
    let (factory, mut fast) =
        ctx.create_stream_factory_with_subscriber::<TestEvent>(StreamConfig {
            capacity: 4,
            subscriber_slots: 2,
            ..TEST_CONFIG
        });
    let mut slow = StreamExplorer::new(ctx.event_system_path())
        .available_streams()
        .next()
        .unwrap()
        .try_connect_typed::<TestEvent>()
        .unwrap();
    let mut tx = factory.try_create_publisher().unwrap();
    publish_values(&mut tx, 0..4);

    let batch = fast.try_recv_batch(cap(4)).unwrap();
    assert_eq!(values(&batch), [0, 1, 2, 3]);
    drop(batch);
    assert_matches!(tx.publish(&TEST_EVENT), Err(PublishError::FailedToSend));

    // Only the first cell can be reused once the slower reader advances.
    let first = slow.try_recv().unwrap();
    assert_eq!(first.decode().unwrap().value, 0);
    assert_matches!(tx.publish(&TEST_EVENT), Err(PublishError::FailedToSend));
    drop(first);
    tx.publish(&TestEvent { value: 4 }).unwrap();
    assert_matches!(tx.publish(&TEST_EVENT), Err(PublishError::FailedToSend));

    assert_eq!(values(&fast.try_recv_batch(cap(4)).unwrap()), [4]);
    assert_eq!(values(&slow.try_recv_batch(cap(4)).unwrap()), [1, 2, 3, 4]);
    assert_is_empty([&mut fast, &mut slow]);
}

#[test]
fn bounded_lane_rotation_and_dynamic_access() {
    let ctx = context();
    let (factory, mut rx) = ctx.create_stream_factory_with_subscriber::<TestEvent>(StreamConfig {
        publisher_slots: 2,
        subscriber_slots: 2,
        ..TEST_CONFIG
    });
    let mut dyn_rx = StreamExplorer::new(ctx.event_system_path())
        .available_streams()
        .next()
        .unwrap()
        .try_connect_dynamic()
        .unwrap();
    let mut hot = factory.try_create_publisher().unwrap();
    let mut sparse = factory.try_create_publisher().unwrap();
    publish_values(&mut hot, 0..4);
    sparse.publish(&TEST_EVENT).unwrap();
    for (lane, expected) in [(0, vec![0, 1]), (1, vec![42]), (0, vec![2, 3])] {
        let b = rx.try_recv_batch(cap(2)).unwrap();
        assert_eq!(b.lane_metadata().lane(), lane);
        assert_eq!(values(&b), expected);
        let d = dyn_rx.recv_batch_timeout(cap(2), Duration::ZERO).unwrap();
        assert_eq!(d.lane_metadata().lane(), lane);
        assert_eq!(d.len(), b.len());
        for (item, value) in d.iter().zip(expected) {
            let DecodedMessage::Struct { mut fields } = item.decode().unwrap() else {
                panic!("expected a struct event");
            };
            let field = fields.next().unwrap().unwrap();
            assert_eq!(field.name(), "value");
            assert_eq!(field.value(), &Value::U64(value));
            assert!(fields.next().is_none());
        }
    }
}

#[event]
enum TestSlotEvent {
    Begin { slot: u64, parent: u64 },
    Frozen { slot: u64 },
}

#[test]
fn dynamic_batch_decodes_each_variant_and_its_fields() {
    fn assert_variant(item: BatchItem<'_, Dynamic>, name: &str, expected: &[(&str, u64)]) {
        let DecodedMessage::Enum {
            variant_name,
            mut fields,
        } = item.decode().unwrap()
        else {
            panic!("expected an enum event");
        };
        assert_eq!(variant_name, name);
        // Dynamic fields are decoded lazily.
        for &(key, value) in expected {
            let field = fields.next().unwrap().unwrap();
            assert_eq!(field.name(), key);
            assert_eq!(field.value(), &Value::U64(value));
        }
        assert!(fields.next().is_none());
    }

    let ctx = context();
    let factory = ctx
        .event_system
        .create_stream::<TestSlotEvent>(common::TEST_STREAM_NAME, TEST_CONFIG)
        .unwrap();
    let mut rx = StreamExplorer::new(ctx.event_system_path())
        .available_streams()
        .next()
        .unwrap()
        .try_connect_dynamic()
        .unwrap();
    let mut tx = factory.try_create_publisher().unwrap();
    tx.publish_batch(&[
        TestSlotEvent::Begin {
            slot: 100,
            parent: 99,
        },
        TestSlotEvent::Frozen { slot: 100 },
    ])
    .unwrap();

    let batch = rx.try_recv_batch(cap(2)).unwrap();
    assert_eq!(batch.len(), 2);
    assert_variant(
        batch.get(0).unwrap(),
        "Begin",
        &[("slot", 100), ("parent", 99)],
    );
    assert_variant(batch.get(1).unwrap(), "Frozen", &[("slot", 100)]);
}

#[test]
fn decode_error_does_not_hide_the_next_item() {
    use {std::num::NonZeroU64, wincode_dynamic::SchemaDynamic};

    // The same u64 wire layout, with stricter validation on read.
    #[derive(wincode::SchemaRead)]
    struct Positive {
        value: NonZeroU64,
    }
    impl SchemaDynamic for Positive {
        fn schema() -> wincode_dynamic::RootSchema {
            TestEvent::schema()
        }
    }

    let ctx = context();
    let (factory, _rx) = ctx.create_stream_factory_with_subscriber::<TestEvent>(StreamConfig {
        subscriber_slots: 2,
        ..TEST_CONFIG
    });
    let mut strict = StreamExplorer::new(ctx.event_system_path())
        .available_streams()
        .next()
        .unwrap()
        .try_connect_typed::<Positive>()
        .unwrap();
    let mut tx = factory.try_create_publisher().unwrap();
    tx.publish(&TestEvent { value: 0 }).unwrap();
    tx.publish(&TEST_EVENT).unwrap();
    let batch = strict.try_recv_batch(cap(2)).unwrap();
    assert_eq!(batch.len(), 2);
    assert!(batch.get(0).unwrap().decode().is_err());
    assert_eq!(batch.get(1).unwrap().decode().unwrap().value.get(), 42);
    drop(batch);
    assert_matches!(strict.try_recv(), Err(TryRecvError::Empty));
}
